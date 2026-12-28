//! Confirm it's you (Node's `Utils/Reauthentication` behind `UserAPI`'s
//! `/user/reauthentication` routes): a session confirms it's its person's
//! with the password and the second step two-factor authentication asks
//! for, or a passkey whose signature over the challenge it was given checks
//! out - never with a key's ID alone - counted per person and client, and
//! signed out after too many wrong attempts.

use crate::support::*;
use async_trait::async_trait;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use axum::http::StatusCode;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use fred::prelude::{Builder, ClientLike, Config, Expiration, KeysInterface};
use ou_auth::account_mail::{
    AccountMail, AccountMailError, AccountMailer, AccountSecurityEvent, AccountSecurityMail,
    BackupCodeUse, ExtendedAccountMail, InMemoryAccountMailer, UndeliveredAccountMailer,
};
use ou_auth::authenticator_codes::{use_authenticator_code, EnteredCode, USED_CODE_MESSAGE};
use ou_auth::crypto_tokens::{
    generate_backup_codes, generate_totp_code, generate_totp_secret, PASSWORD_HASH_CURRENT_PREFIX,
};
use ou_auth::passkeys::FailingChallengeStore;
use ou_auth::reauthentication::{
    KIND_REQUIRED_MESSAGE, NO_PASSKEY_MESSAGE, NO_SECURITY_KEY_MESSAGE,
    PASSKEY_NOT_ACCEPTED_MESSAGE, SECURITY_KEY_NOT_ACCEPTED_MESSAGE,
};
use ou_auth::request_origin::RequestOriginEmailVars;
use ou_auth::HttpProtocol;
use ou_base_api::UserSessionClaims;
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_crypto::{
    generate_password_salt, hash_password, legacy_hash_bare, legacy_hash_v2, verify_password,
};
use ou_domain_core::reauthentication::{
    CHALLENGE_STORE_UNAVAILABLE_MESSAGE, NO_PASSWORD_MESSAGE, PASSWORD_REQUIRED_MESSAGE,
    SECOND_STEP_REQUIRED_MESSAGE, SIGNED_OUT_MESSAGE, SIGN_IN_AGAIN_MESSAGE,
    TOO_MANY_ATTEMPTS_MESSAGE, UNAVAILABLE_MESSAGE, WRONG_BACKUP_CODE_MESSAGE, WRONG_CODE_MESSAGE,
    WRONG_PASSWORD_MESSAGE,
};
use ou_domain_core::{
    CoreDomainConfig, CoreDomainState, DomainError, GlobalConfigState,
    InMemoryReauthenticationStore, ReauthenticationStore, UserRecord, UserTotpAuthenticator,
    UserWebAuthnCredential,
};
use ou_security::{
    DistinctRefusal, IdentityRateLimit, IdentityRateLimitConfig, ManualClock, RateLimitStore,
    RateLimitStoreError,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

const HOST: &str = "oneuptime.example.com";
const ORIGIN: &str = "https://oneuptime.example.com";
const PASSWORD: &str = "correct horse battery";
const NOBODY: &str = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
/// The session `Fixture` signs `OWNER` in with (`session_of(OWNER)`).
const OWNER_SESSION: &str = "5e551010-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const NOT_FROM_A_SESSION: &str = "How you sign in can only be changed from a session you signed in to, after you confirm it's you.";
/// 2026-01-01T00:10:00Z: `START_MS` and the ten minutes a confirmation lasts.
const CONFIRMED_UNTIL: &str = "2026-01-01T00:10:00.000Z";

/// User present.
const UP: u8 = 0x01;
/// User verified.
const UV: u8 = 0x04;

/// The server at `HOST`, over HTTPS.
fn world() -> Res<Fixture> {
    world_with(|_| {})
}

fn world_with(customize: impl FnOnce(&mut CoreDomainState)) -> Res<Fixture> {
    Fixture::build(at_host(), customize)
}

/// The configuration of the server at `HOST`, over HTTPS.
fn at_host() -> CoreDomainConfig {
    CoreDomainConfig {
        host: HOST.to_string(),
        http_protocol: HttpProtocol::Https,
        ..CoreDomainConfig::default()
    }
}

/// An authenticator holding one ES256 key.
struct Key {
    pair: EcdsaKeyPair,
    credential_id: String,
}

impl Key {
    fn new(name: &str) -> Res<Self> {
        let alg = &ECDSA_P256_SHA256_ASN1_SIGNING;
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(alg, &SystemRandom::new()).map_err(|_| "key")?;
        let pair = EcdsaKeyPair::from_pkcs8(alg, pkcs8.as_ref()).map_err(|_| "key")?;
        Ok(Self {
            pair,
            credential_id: URL_SAFE_NO_PAD.encode(name),
        })
    }

    /// The key as an account keeps it (Node's `UserWebAuthn` row): its
    /// public key in COSE, in standard base64.
    fn row(
        &self,
        id: &str,
        is_passkey: impl Into<Option<bool>>,
        counter: u32,
    ) -> UserWebAuthnCredential {
        let point = self.pair.public_key().as_ref();
        let mut cose = vec![0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20];
        cose.extend(point.iter().skip(1).take(32));
        cose.extend([0x22, 0x58, 0x20]);
        cose.extend(point.iter().skip(33));
        UserWebAuthnCredential {
            id: id.to_string(),
            name: "Phone".to_string(),
            created_at_ms: 1,
            credential_id: self.credential_id.clone(),
            public_key: STANDARD.encode(cose),
            counter,
            is_passkey: is_passkey.into(),
            transports: vec!["internal".to_string()],
            is_verified: true,
        }
    }

    /// The browser's `AuthenticationResponseJSON` for `ceremony`, signed by this key.
    fn answer(&self, ceremony: &Ceremony) -> Res<Value> {
        let client_data = json!({
            "type": "webauthn.get",
            "challenge": ceremony.challenge,
            "origin": ceremony.origin,
        })
        .to_string();
        let mut authenticator_data = Sha256::digest(HOST.as_bytes()).to_vec();
        authenticator_data.push(ceremony.flags);
        authenticator_data.extend(ceremony.counter.to_be_bytes());
        let mut signed = authenticator_data.clone();
        signed.extend(Sha256::digest(client_data.as_bytes()));
        let signature = self
            .pair
            .sign(&SystemRandom::new(), &signed)
            .map_err(|_| "sign")?;
        Ok(json!({
            "id": self.credential_id,
            "rawId": self.credential_id,
            "type": "public-key",
            "response": {
                "clientDataJSON": URL_SAFE_NO_PAD.encode(client_data),
                "authenticatorData": URL_SAFE_NO_PAD.encode(authenticator_data),
                "signature": URL_SAFE_NO_PAD.encode(signature.as_ref()),
            },
            "clientExtensionResults": {},
        }))
    }

    /// Answers `challenge` as a user-verified passkey at OneUptime, counting `counter`.
    fn sign(&self, challenge: &str, counter: u32) -> Res<Value> {
        self.answer(&Ceremony {
            challenge: challenge.to_string(),
            origin: ORIGIN,
            flags: UP | UV,
            counter,
        })
    }
}

/// What an authenticator signs.
struct Ceremony {
    challenge: String,
    origin: &'static str,
    flags: u8,
    counter: u32,
}

/// `OWNER`, with a password, changed by `change`.
fn owner(fx: &Fixture, change: impl FnOnce(&mut UserRecord)) -> Res<()> {
    let salt = generate_password_salt();
    let mut owner = UserRecord::new(OWNER, "owner@acme.test", "Olive Owner");
    owner.password_hash = Some(hash_password(
        PASSWORD,
        &salt,
        &fx.state.config.encryption_secret,
    )?);
    owner.password_salt = Some(salt);
    change(&mut owner);
    fx.store.insert_user(owner);
    Ok(())
}

/// A verified authenticator app showing codes of `secret`.
fn app(secret: &str) -> UserTotpAuthenticator {
    UserTotpAuthenticator {
        id: "0f000000-0000-4000-8000-000000000001".to_string(),
        name: "Phone".to_string(),
        secret: secret.to_string(),
        is_verified: true,
    }
}

fn code_now(fx: &Fixture, secret: &str) -> Res<String> {
    let seconds = u64::try_from(fx.now_ms() / 1_000)?;
    Ok(generate_totp_code(secret, seconds)?)
}

async fn stored_owner(fx: &Fixture) -> Res<UserRecord> {
    fx.store
        .get_user(OWNER)
        .await?
        .ok_or_else(|| "no owner".into())
}

/// `answer` sent to `fx`, to confirm the session `token` is signed in to.
async fn confirm_with(fx: &Fixture, token: &str, answer: Value) -> Res<Reply> {
    fx.post("/api/user/reauthentication")
        .bearer(token)
        .json(json!({ "passkeyCredential": answer }))
        .send()
        .await
}

async fn confirm(fx: &Fixture, body: Value) -> Res<Reply> {
    fx.post("/api/user/reauthentication")
        .by_owner()
        .json(body)
        .send()
        .await
}

async fn status(fx: &Fixture) -> Res<Value> {
    let reply = fx
        .get("/api/user/reauthentication")
        .by_owner()
        .send()
        .await?;
    reply.assert_ok();
    Ok(reply.json)
}

async fn prompt(fx: &Fixture, kind: &str) -> Res<Reply> {
    fx.post("/api/user/reauthentication/webauthn-options")
        .by_owner()
        .json(json!({ "kind": kind }))
        .send()
        .await
}

/// The challenge of a new prompt for a key of `kind`.
async fn challenge(fx: &Fixture, kind: &str) -> Res<String> {
    let reply = prompt(fx, kind).await?;
    reply.assert_ok();
    Ok(reply.json["options"]["challenge"]
        .as_str()
        .ok_or("no challenge")?
        .to_string())
}

#[track_caller]
fn assert_not_cached(reply: &Reply) {
    let header = |name: &str| reply.headers.get(name).and_then(|v| v.to_str().ok());
    assert_eq!(
        (header("cache-control"), header("pragma"), header("expires")),
        (
            Some("no-store, no-cache, must-revalidate"),
            Some("no-cache"),
            Some("0")
        )
    );
}

/// A key's ID confirms nothing: only its signature over a challenge this
/// session was given, from OneUptime's origin, counting up, does - once.
#[tokio::test]
async fn a_key_confirms_only_with_its_signature_over_the_challenge_it_was_given() -> TestResult {
    let fx = world()?;
    let key = Key::new("laptop")?;
    let row = key.row("0f000000-0000-4000-8000-0000000000b1", true, 0);
    owner(&fx, |owner| owner.webauthn_credentials = vec![row])?;
    let id_only =
        json!({ "id": key.credential_id, "rawId": key.credential_id, "type": "public-key" });

    for answer in [id_only, json!(key.credential_id)] {
        confirm(&fx, json!({ "passkeyCredential": answer }))
            .await?
            .assert_error(StatusCode::BAD_REQUEST, PASSKEY_NOT_ACCEPTED_MESSAGE);
    }
    for id in [
        key.credential_id.as_str(),
        "0f000000-0000-4000-8000-0000000000b1",
    ] {
        confirm(&fx, json!({ "webauthnCredentialId": id }))
            .await?
            .assert_error(StatusCode::BAD_REQUEST, PASSWORD_REQUIRED_MESSAGE);
    }
    let challenge_now = challenge(&fx, "Passkey").await?;
    let impostor = Key::new("laptop")?.sign(&challenge_now, 1)?;
    confirm(&fx, json!({ "passkeyCredential": impostor }))
        .await?
        .assert_error(StatusCode::BAD_REQUEST, PASSKEY_NOT_ACCEPTED_MESSAGE);
    // The challenge went with the answer that was refused.
    let spent = key.sign(&challenge_now, 1)?;
    confirm(&fx, json!({ "passkeyCredential": spent }))
        .await?
        .assert_error(StatusCode::BAD_REQUEST, PASSKEY_NOT_ACCEPTED_MESSAGE);
    assert_eq!(status(&fx).await?["isConfirmed"], json!(false));

    let signed = key.sign(&challenge(&fx, "Passkey").await?, 7)?;
    let reply = confirm(&fx, json!({ "passkeyCredential": signed.clone() })).await?;
    reply.assert_ok();
    assert_not_cached(&reply);
    assert_eq!(reply.json, json!({ "confirmedUntil": CONFIRMED_UNTIL }));
    assert_eq!(stored_owner(&fx).await?.webauthn_credentials[0].counter, 7);
    let now = status(&fx).await?;
    assert_eq!(
        (&now["isConfirmed"], &now["confirmedUntil"]),
        (&json!(true), &json!(CONFIRMED_UNTIL))
    );

    // Not twice, nor from another origin, nor unverified, nor with a count
    // that does not go up.
    fx.advance_ms(15 * 60_000);
    confirm(&fx, json!({ "passkeyCredential": signed }))
        .await?
        .assert_error(StatusCode::BAD_REQUEST, PASSKEY_NOT_ACCEPTED_MESSAGE);
    let elsewhere = key.answer(&Ceremony {
        challenge: challenge(&fx, "Passkey").await?,
        origin: "https://oneuptime.example.org",
        flags: UP | UV,
        counter: 8,
    })?;
    let unverified = key.answer(&Ceremony {
        challenge: challenge(&fx, "Passkey").await?,
        origin: ORIGIN,
        flags: UP,
        counter: 8,
    })?;
    let replayed_count = key.sign(&challenge(&fx, "Passkey").await?, 7)?;
    for refused in [elsewhere, unverified, replayed_count] {
        confirm(&fx, json!({ "passkeyCredential": refused }))
            .await?
            .assert_error(StatusCode::BAD_REQUEST, PASSKEY_NOT_ACCEPTED_MESSAGE);
    }
    Ok(())
}

/// A server keeps a prompt's challenge in its cache under Node's key
/// (`webauthn-reauthentication-<session>`), as Node's `UserWebAuthnService`
/// keeps it, and takes it when it is answered.
#[tokio::test]
async fn a_server_keeps_a_prompts_challenge_in_its_cache_under_nodes_key() -> TestResult {
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let fx = Fixture::on_server_with(at_host(), Arc::clone(&cache))?;
    let key = Key::new("laptop")?;
    let row = key.row("0f000000-0000-4000-8000-0000000000b1", true, 0);
    owner(&fx, |owner| owner.webauthn_credentials = vec![row])?;
    let challenge_now = challenge(&fx, "Passkey").await?;
    let kept_under = format!("webauthn-reauthentication-{OWNER_SESSION}");
    let kept = cache.get(&kept_under).await?.ok_or("no challenge kept")?;
    assert_eq!(
        serde_json::from_str::<Value>(&kept)?,
        json!({ "challenge": challenge_now, "kind": "Passkey", "userId": OWNER })
    );
    let signed = key.sign(&challenge_now, 1)?;
    confirm(&fx, json!({ "passkeyCredential": signed }))
        .await?
        .assert_ok();
    assert_eq!(cache.get(&kept_under).await?, None);
    assert_eq!(status(&fx).await?["isConfirmed"], json!(true));
    Ok(())
}

/// A prompt started on one server is answered on another - as after a
/// restart, or a prompt Node's release started - where they keep prompts
/// in Valkey as Node does: under `webauthn-reauthentication-<session>`,
/// for five minutes, taken once.
#[tokio::test]
async fn a_prompt_started_on_one_server_is_answered_on_another() -> TestResult {
    let url = ou_testkit::or_skip!(ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)?);
    let started_on = Fixture::on_server_with(
        at_host(),
        Arc::new(ValkeyCacheBackend::connect(&url).await?),
    )?;
    let answered_on = Fixture::on_server_with(
        at_host(),
        Arc::new(ValkeyCacheBackend::connect(&url).await?),
    )?;
    let node = Builder::from_config(Config::from_url(&url)?).build()?;
    node.init().await?;
    // A person and a session of this test's own, apart from any other run.
    let person = uuid::Uuid::new_v4().to_string();
    let session = uuid::Uuid::new_v4().to_string();
    let key = Key::new("laptop")?;
    for fx in [&started_on, &answered_on] {
        let mut account = UserRecord::new(&person, format!("{person}@acme.test"), "Pat Person");
        account.webauthn_credentials =
            vec![key.row("0f000000-0000-4000-8000-0000000000b1", true, 0)];
        fx.store.insert_user(account);
    }
    let token = started_on.resolver.sign_user_jwt(&UserSessionClaims {
        user_id: person.clone(),
        session_id: Some(session.clone()),
        is_master_admin: false,
        exp: None,
    })?;
    let kept_under = format!("webauthn-reauthentication-{session}");

    let prompt = started_on
        .post("/api/user/reauthentication/webauthn-options")
        .bearer(&token)
        .json(json!({ "kind": "Passkey" }))
        .send()
        .await?;
    prompt.assert_ok();
    let challenge_now = prompt.json["options"]["challenge"]
        .as_str()
        .ok_or("no challenge")?
        .to_string();
    let kept: Option<String> = node.get(&kept_under).await?;
    assert_eq!(
        serde_json::from_str::<Value>(&kept.ok_or("no challenge kept")?)?,
        json!({ "challenge": challenge_now, "kind": "Passkey", "userId": person })
    );
    let ttl: i64 = node.ttl(&kept_under).await?;
    assert!((290..=300).contains(&ttl), "{ttl}");

    let signed = key.sign(&challenge_now, 1)?;
    confirm_with(&answered_on, &token, signed.clone())
        .await?
        .assert_ok();
    let left: i64 = node.exists(&kept_under).await?;
    assert_eq!(left, 0);
    confirm_with(&started_on, &token, signed)
        .await?
        .assert_error(StatusCode::BAD_REQUEST, PASSKEY_NOT_ACCEPTED_MESSAGE);

    // Node's release keeps a prompt with `SET ... EX 300`.
    let from_node = URL_SAFE_NO_PAD.encode(uuid::Uuid::new_v4().as_bytes());
    let started_by_node =
        json!({ "challenge": from_node, "kind": "Passkey", "userId": person }).to_string();
    let _: () = node
        .set(
            &kept_under,
            started_by_node.as_str(),
            Some(Expiration::EX(300)),
            None,
            false,
        )
        .await?;
    confirm_with(&answered_on, &token, key.sign(&from_node, 2)?)
        .await?
        .assert_ok();

    let _: i64 = node
        .del(vec![
            kept_under,
            format!("reauthentication:confirmed:{session}"),
            format!("reauthentication:attempts:{session}"),
        ])
        .await?;
    node.quit().await?;
    Ok(())
}

/// What the prompt reads (Node's `getStatus`): what the account confirms
/// with, read now, and where the session stands.
#[tokio::test]
async fn the_status_says_what_each_account_confirms_with() -> TestResult {
    let fx = world()?;
    let sign_in_page = json!({
        "route": null,
        "provider": "SignInPage",
        "providerName": null,
        "refusal": null,
        "canUseSignInLink": true,
    });
    let reply = fx
        .get("/api/user/reauthentication")
        .by_owner()
        .send()
        .await?;
    reply.assert_ok();
    assert_not_cached(&reply);
    assert_eq!(
        reply.json,
        json!({
            "isConfirmed": false,
            "confirmedUntil": null,
            "windowInMinutes": 10,
            "methods": { "password": false, "secondStep": null, "passkey": false, "signInAgain": true },
            "signInAgain": sign_in_page,
        })
    );
    let switches: [fn(&mut GlobalConfigState); 2] = [
        |config| config.require_sso_for_login = true,
        |config| config.disable_magic_link_login = true,
    ];
    for turn_off in switches {
        let mut config = GlobalConfigState::default();
        turn_off(&mut config);
        fx.store.set_global_config(config).await?;
        assert_eq!(
            status(&fx).await?["signInAgain"]["canUseSignInLink"],
            json!(false)
        );
    }

    let secret = generate_totp_secret();
    let key = Key::new("yubikey")?;
    let passkey = Key::new("phone")?;
    let codes = generate_backup_codes(OWNER, &fx.state.config.encryption_secret);
    let everything = |owner: &mut UserRecord| {
        owner.enable_two_factor_auth = true;
        owner.totp_authenticators = vec![app(&secret)];
        owner.webauthn_credentials = vec![
            key.row("0f000000-0000-4000-8000-0000000000b1", false, 0),
            UserWebAuthnCredential {
                is_verified: false,
                ..passkey.row("0f000000-0000-4000-8000-0000000000b2", true, 0)
            },
        ];
        owner.backup_code_hashes = codes.iter().map(|(_, hash)| hash.clone()).collect();
    };
    owner(&fx, everything)?;
    let now = status(&fx).await?;
    assert_eq!(
        (&now["methods"], &now["signInAgain"]),
        (
            &json!({
                "password": true,
                "secondStep": { "authenticatorApp": true, "securityKey": true, "backupCode": true },
                "passkey": false,
                "signInAgain": false,
            }),
            &Value::Null
        )
    );
    // Two-factor authentication off, or on with no step set up: the password alone.
    owner(&fx, |owner| {
        everything(owner);
        owner.enable_two_factor_auth = false;
    })?;
    assert_eq!(status(&fx).await?["methods"]["secondStep"], Value::Null);
    owner(&fx, |owner| {
        owner.enable_two_factor_auth = true;
        owner.totp_authenticators = vec![UserTotpAuthenticator {
            is_verified: false,
            ..app(&secret)
        }];
    })?;
    assert_eq!(status(&fx).await?["methods"]["secondStep"], Value::Null);
    // A password OneUptime generated is no password; a verified passkey is
    // one, and so may be a key from before OneUptime recorded what it was
    // registered as (#17003).
    for (registered_as, confirms) in [(Some(true), true), (None, true), (Some(false), false)] {
        owner(&fx, |owner| {
            owner.is_password_generated = true;
            owner.webauthn_credentials =
                vec![passkey.row("0f000000-0000-4000-8000-0000000000b2", registered_as, 0)];
        })?;
        assert_eq!(
            status(&fx).await?["methods"],
            json!({
                "password": false,
                "secondStep": null,
                "passkey": confirms,
                "signInAgain": !confirms,
            }),
            "{registered_as:?}"
        );
    }

    // The server's requirement of master admins asks them for their second step.
    let strict = Fixture::new()?;
    strict.require_two_factor_of_master_admins().await?;
    let salt = generate_password_salt();
    let mut master = UserRecord::new(MASTER, "master@oneuptime.test", "Mara Master");
    master.is_master_admin = true;
    master.password_hash = Some(hash_password(
        PASSWORD,
        &salt,
        &strict.state.config.encryption_secret,
    )?);
    master.password_salt = Some(salt);
    master.totp_authenticators = vec![app(&secret)];
    strict.store.insert_user(master);
    let reply = strict
        .get("/api/user/reauthentication")
        .by_master()
        .send()
        .await?;
    assert_eq!(
        reply.json["methods"]["secondStep"],
        json!({ "authenticatorApp": true, "securityKey": false, "backupCode": false })
    );
    Ok(())
}

/// `OWNER` with two-factor authentication on and ten backup codes, as they were shown.
fn owner_with_backup_codes(fx: &Fixture) -> Res<Vec<String>> {
    let codes = generate_backup_codes(OWNER, &fx.state.config.encryption_secret);
    let (shown, hashes): (Vec<String>, Vec<String>) = codes.into_iter().unzip();
    owner(fx, |owner| {
        owner.enable_two_factor_auth = true;
        owner.totp_authenticators = vec![app(&generate_totp_secret())];
        owner.backup_code_hashes = hashes;
    })?;
    Ok(shown)
}

/// A backup code works once, and whoever has them can confirm in the owner's place: each one spent
/// is told to the account's address, with how many are left, when, from where and on which device.
/// A wrong one, and one already spent, sends nothing.
#[tokio::test]
async fn a_backup_code_that_confirmed_is_told_to_the_accounts_owner() -> TestResult {
    let mailer = Arc::new(InMemoryAccountMailer::new());
    let outbox = Arc::clone(&mailer);
    let fx = world_with(|state| state.account_mailer = mailer)?;
    let codes = owner_with_backup_codes(&fx)?;
    for (code, status) in [
        ("AAAAA-BBBBB", StatusCode::BAD_REQUEST),
        (&codes[0], StatusCode::OK),
        (&codes[0], StatusCode::BAD_REQUEST),
    ] {
        let reply = fx
            .post("/api/user/reauthentication")
            .by_owner()
            .via_peer(SocketAddr::from(([203, 0, 113, 24], 50_000)))
            .header("user-agent", "curl/8.5.0")
            .json(json!({ "password": PASSWORD, "backupCode": code }))
            .send()
            .await?;
        assert_eq!(reply.status, status, "{code}: {}", reply.json);
    }
    fx.state.after_answer.wait().await;
    let told = AccountSecurityMail {
        to: "owner@acme.test".to_string(),
        event: AccountSecurityEvent::BackupCodeUsed {
            remaining: 9,
            used_for: BackupCodeUse::ConfirmItsYou,
        },
        origin: RequestOriginEmailVars {
            requested_at: "Jan 1, 2026, 12:00 AM UTC".to_string(),
            request_ip_address: "203.0.113.24".to_string(),
            request_location: String::new(),
            request_device: "curl".to_string(),
        },
        language: None,
    };
    assert_eq!(outbox.sent_security(), [told]);
    Ok(())
}

/// A mail server that takes an email and never answers.
#[derive(Debug)]
struct NeverAnswers;

#[async_trait]
impl AccountMailer for NeverAnswers {
    async fn send(&self, _: AccountMail) {
        std::future::pending().await
    }
    async fn try_send(&self, _: AccountMail) -> Result<(), AccountMailError> {
        std::future::pending().await
    }
    async fn is_email_configured(&self) -> Option<bool> {
        Some(true)
    }
    async fn send_extended(&self, _: ExtendedAccountMail) {
        std::future::pending().await
    }
    async fn send_asked_from(&self, _: AccountMail, _: RequestOriginEmailVars) {
        std::future::pending().await
    }
    async fn send_security(&self, _: AccountSecurityMail) {
        std::future::pending().await
    }
}

/// The code is spent and the confirmation stands whatever becomes of the email: the answer waits
/// for no mail server, and is the same on a server that has none.
#[tokio::test]
async fn a_confirmation_does_not_wait_for_the_email_about_its_backup_code() -> TestResult {
    let mailers: [Arc<dyn AccountMailer>; 2] =
        [Arc::new(NeverAnswers), Arc::new(UndeliveredAccountMailer)];
    for mailer in mailers {
        let fx = world_with(|state| state.account_mailer = mailer)?;
        let codes = owner_with_backup_codes(&fx)?;
        let proof = json!({ "password": PASSWORD, "backupCode": codes[0] });
        let answer = tokio::time::timeout(Duration::from_secs(30), confirm(&fx, proof)).await??;
        answer.assert_ok();
        assert_eq!(answer.json, json!({ "confirmedUntil": CONFIRMED_UNTIL }));
        assert_eq!(stored_owner(&fx).await?.backup_code_hashes.len(), 9);
    }
    Ok(())
}

/// The password, then - only once it is right - the second step two-factor
/// authentication asks for: a code, a backup code (spent) or a security key.
#[tokio::test]
async fn a_password_confirms_with_the_second_step_two_factor_authentication_asks_for() -> TestResult
{
    let fx = world()?;
    let secret = generate_totp_secret();
    let key = Key::new("yubikey")?;
    let codes = generate_backup_codes(OWNER, &fx.state.config.encryption_secret);
    owner(&fx, |owner| {
        owner.enable_two_factor_auth = true;
        owner.totp_authenticators = vec![app(&secret)];
        owner.webauthn_credentials =
            vec![key.row("0f000000-0000-4000-8000-0000000000b1", false, 0)];
        owner.backup_code_hashes = codes.iter().map(|(_, hash)| hash.clone()).collect();
    })?;
    let backup_code = codes[0].0.clone();

    for (body, refusal) in [
        (json!({}), PASSWORD_REQUIRED_MESSAGE),
        (json!({ "password": "" }), PASSWORD_REQUIRED_MESSAGE),
        (json!({ "password": 12345678 }), PASSWORD_REQUIRED_MESSAGE),
        (
            json!({ "password": PASSWORD }),
            SECOND_STEP_REQUIRED_MESSAGE,
        ),
        (
            json!({ "password": PASSWORD, "code": "  ", "backupCode": " " }),
            SECOND_STEP_REQUIRED_MESSAGE,
        ),
        (
            json!({ "password": PASSWORD, "securityKeyCredential": "" }),
            SECOND_STEP_REQUIRED_MESSAGE,
        ),
        (
            json!({ "password": "not it", "backupCode": backup_code }),
            WRONG_PASSWORD_MESSAGE,
        ),
        (
            json!({ "password": PASSWORD, "code": "000000" }),
            WRONG_CODE_MESSAGE,
        ),
    ] {
        confirm(&fx, body)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, refusal);
    }
    // A wrong password spent no backup code.
    assert_eq!(stored_owner(&fx).await?.backup_code_hashes.len(), 10);

    let code = code_now(&fx, &secret)?;
    confirm(&fx, json!({ "password": PASSWORD, "code": code }))
        .await?
        .assert_ok();
    // A new window of the rate limit, for the rest.
    fx.advance_ms(15 * 60_000);
    confirm(
        &fx,
        json!({ "password": PASSWORD, "backupCode": backup_code.to_lowercase() }),
    )
    .await?
    .assert_ok();
    assert_eq!(stored_owner(&fx).await?.backup_code_hashes.len(), 9);
    for spent in [backup_code.as_str(), "-"] {
        confirm(&fx, json!({ "password": PASSWORD, "backupCode": spent }))
            .await?
            .assert_error(StatusCode::BAD_REQUEST, WRONG_BACKUP_CODE_MESSAGE);
    }

    // A security key as the second step needs no user verification.
    let touched = key.answer(&Ceremony {
        challenge: challenge(&fx, "SecurityKey").await?,
        origin: ORIGIN,
        flags: UP,
        counter: 1,
    })?;
    confirm(
        &fx,
        json!({ "password": PASSWORD, "securityKeyCredential": touched.clone() }),
    )
    .await?
    .assert_ok();
    confirm(
        &fx,
        json!({ "password": PASSWORD, "securityKeyCredential": touched }),
    )
    .await?
    .assert_error(StatusCode::BAD_REQUEST, SECURITY_KEY_NOT_ACCEPTED_MESSAGE);
    Ok(())
}

/// A code of an authenticator app works once, at the sign-in and here: one
/// that signed its owner in confirms nothing, nor does one that confirmed do
/// so again. The next one does. While used codes cannot be kept, none does.
#[tokio::test]
async fn a_code_of_an_authenticator_app_confirms_once() -> TestResult {
    let secret = generate_totp_secret();
    let with_the_app = |owner: &mut UserRecord| {
        owner.enable_two_factor_auth = true;
        owner.totp_authenticators = vec![app(&secret)];
    };
    let proof = |code: &str| json!({ "password": PASSWORD, "code": code });

    let fx = world()?;
    owner(&fx, with_the_app)?;
    let at_sign_in = code_now(&fx, &secret)?;
    let now = u64::try_from(fx.now_ms() / 1_000)?;
    let used = fx.state.challenges.as_ref();
    let entered = use_authenticator_code(used, &app(&secret).id, &secret, &at_sign_in, now).await?;
    assert_eq!(entered, EnteredCode::Right);
    confirm(&fx, proof(&at_sign_in))
        .await?
        .assert_error(StatusCode::BAD_REQUEST, USED_CODE_MESSAGE);
    fx.advance_ms(30_000);
    let next = code_now(&fx, &secret)?;
    confirm(&fx, proof(&next)).await?.assert_ok();
    confirm(&fx, proof(&next))
        .await?
        .assert_error(StatusCode::BAD_REQUEST, USED_CODE_MESSAGE);

    let forgetful = world_with(|state| state.challenges = Arc::new(FailingChallengeStore))?;
    owner(&forgetful, with_the_app)?;
    let code = code_now(&forgetful, &secret)?;
    confirm(&forgetful, proof(&code))
        .await?
        .assert_error(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE_MESSAGE);
    Ok(())
}

/// A proof that does not fit what the account confirms with says so, checks
/// no secret, and is not counted against the session.
#[tokio::test]
async fn a_proof_must_fit_what_the_account_confirms_with() -> TestResult {
    let fx = world()?;
    let key = Key::new("phone")?;
    let answer = json!({ "id": "x", "rawId": "x", "type": "public-key" });
    let cases = [
        (None, json!({ "password": PASSWORD }), SIGN_IN_AGAIN_MESSAGE),
        (
            Some(false),
            json!({ "passkeyCredential": answer }),
            NO_PASSKEY_MESSAGE,
        ),
        (
            Some(true),
            json!({ "password": PASSWORD }),
            NO_PASSWORD_MESSAGE,
        ),
    ];
    for (passkey, body, refusal) in cases {
        let mut account = UserRecord::new(OWNER, "owner@acme.test", "Olive Owner");
        if let Some(is_passkey) = passkey {
            account.webauthn_credentials =
                vec![key.row("0f000000-0000-4000-8000-0000000000b1", is_passkey, 0)];
        }
        fx.store.insert_user(account);
        confirm(&fx, body)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, refusal);
    }
    let secret = generate_totp_secret();
    owner(&fx, |owner| {
        owner.enable_two_factor_auth = true;
        owner.totp_authenticators = vec![app(&secret)];
    })?;
    for _ in 0..6 {
        confirm(
            &fx,
            json!({ "password": PASSWORD, "securityKeyCredential": answer }),
        )
        .await?
        .assert_error(StatusCode::BAD_REQUEST, NO_SECURITY_KEY_MESSAGE);
    }
    // Six refusals, none counted: a wrong password is still only wrong.
    confirm(&fx, json!({ "password": "not it", "code": "123456" }))
        .await?
        .assert_error(StatusCode::BAD_REQUEST, WRONG_PASSWORD_MESSAGE);

    // A key's answer that is falsy is no answer.
    fx.advance_ms(15 * 60_000);
    owner(&fx, |_| {})?;
    for nothing in [json!(null), json!(false), json!(0), json!("")] {
        confirm(
            &fx,
            json!({ "password": PASSWORD, "passkeyCredential": nothing }),
        )
        .await?
        .assert_ok();
    }
    Ok(())
}

/// A confirmation is the session's, for ten minutes, and its person's.
#[tokio::test]
async fn a_confirmation_lasts_ten_minutes_for_its_own_session() -> TestResult {
    let fx = world()?;
    owner(&fx, |_| {})?;
    confirm(&fx, json!({ "password": PASSWORD }))
        .await?
        .assert_ok();
    let other_session = fx.resolver.sign_user_jwt(&UserSessionClaims {
        user_id: OWNER.to_string(),
        session_id: Some("5e551020-bbbb-4bbb-8bbb-bbbbbbbbbbbb".to_string()),
        is_master_admin: false,
        exp: None,
    })?;
    let elsewhere = fx
        .get("/api/user/reauthentication")
        .bearer(&other_session)
        .send()
        .await?;
    assert_eq!(elsewhere.json["isConfirmed"], json!(false));

    fx.advance_ms(10 * 60_000 - 1);
    assert_eq!(status(&fx).await?["confirmedUntil"], json!(CONFIRMED_UNTIL));
    fx.advance_ms(1);
    assert_eq!(status(&fx).await?["isConfirmed"], json!(false));

    // Kept for somebody else, or unreadable: no confirmation.
    let key = format!("reauthentication:confirmed:{OWNER_SESSION}");
    let ten_minutes = Duration::from_secs(600);
    for kept in [
        json!({ "userId": MEMBER, "confirmedAt": fx.now_ms() }).to_string(),
        json!({ "userId": OWNER, "confirmedAt": "now" }).to_string(),
        "not json".to_string(),
    ] {
        fx.state
            .reauthentication
            .set(&key, kept, ten_minutes)
            .await?;
        assert_eq!(status(&fx).await?["isConfirmed"], json!(false));
    }
    let upper_case = json!({ "userId": OWNER.to_uppercase(), "confirmedAt": fx.now_ms() });
    fx.state
        .reauthentication
        .set(&key, upper_case.to_string(), ten_minutes)
        .await?;
    assert_eq!(status(&fx).await?["isConfirmed"], json!(true));
    Ok(())
}

/// `OWNER`'s password, stored as `hash` with `salt`.
fn owner_hashed(fx: &Fixture, hash: &str, salt: Option<&str>) -> Res<()> {
    owner(fx, |owner| {
        owner.password_hash = Some(hash.to_string());
        owner.password_salt = salt.map(ToString::to_string);
    })
}

/// Whether `user`'s password is `PASSWORD`, hashed as today's are under
/// `secret`, with a salt other than `salt`.
fn hashed_again(user: &UserRecord, secret: &str, salt: Option<&str>) -> Res<bool> {
    let hash = user.password_hash.as_deref().unwrap_or_default();
    let new_salt = user.password_salt.as_deref();
    Ok(hash.starts_with(PASSWORD_HASH_CURRENT_PREFIX)
        && new_salt.is_some()
        && new_salt != salt
        && verify_password(PASSWORD, hash, new_salt, secret)?
        && !user.is_password_generated)
}

/// While `ENCRYPTION_SECRET` is rotated, a password hashed with the secret
/// before confirms, and is hashed again with the secret now and a new salt,
/// as Node's `verifyHashedColumnValue` hashes it; one hashed with another
/// secret confirms nothing and is left as it is, as is one hashed as today's
/// are. Once the rotation is over, the secret before confirms nothing.
#[tokio::test]
async fn a_password_hashed_with_the_secret_before_confirms_and_is_hashed_again() -> TestResult {
    let before = ["the", "secret", "before"].join("-");
    let rotating = CoreDomainConfig {
        previous_encryption_secret: Some(before.clone()),
        ..at_host()
    };
    let fx = Fixture::build(rotating, |_| {})?;
    let secret = fx.state.config.encryption_secret.clone();
    let salt = generate_password_salt();

    let other = hash_password(PASSWORD, &salt, "another-secret")?;
    owner_hashed(&fx, &other, Some(&salt))?;
    confirm(&fx, json!({ "password": PASSWORD }))
        .await?
        .assert_error(StatusCode::BAD_REQUEST, WRONG_PASSWORD_MESSAGE);
    assert_eq!(stored_owner(&fx).await?.password_hash, Some(other));

    let under_before = hash_password(PASSWORD, &salt, &before)?;
    owner_hashed(&fx, &under_before, Some(&salt))?;
    confirm(&fx, json!({ "password": PASSWORD }))
        .await?
        .assert_ok();
    let rehashed = stored_owner(&fx).await?;
    assert!(hashed_again(&rehashed, &secret, Some(&salt))?);

    confirm(&fx, json!({ "password": PASSWORD }))
        .await?
        .assert_ok();
    let again = stored_owner(&fx).await?;
    assert_eq!(
        (again.password_hash, again.password_salt),
        (rehashed.password_hash, rehashed.password_salt)
    );

    let over = world()?;
    owner_hashed(&over, &under_before, Some(&salt))?;
    confirm(&over, json!({ "password": PASSWORD }))
        .await?
        .assert_error(StatusCode::BAD_REQUEST, WRONG_PASSWORD_MESSAGE);
    assert_eq!(stored_owner(&over).await?.password_hash, Some(under_before));
    Ok(())
}

/// A password whose hash an older scheme wrote - salted or bare SHA-256 -
/// confirms and is hashed again as today's are, with a new salt. One that
/// could not be stored hashed again still confirms, its hash left as it was:
/// a right password is not refused for a write that failed, as Node's is not.
#[tokio::test]
async fn an_older_hash_is_hashed_again_and_a_failed_write_refuses_nothing() -> TestResult {
    let fx = world()?;
    let secret = fx.state.config.encryption_secret.clone();
    let salt = generate_password_salt();
    let salted = legacy_hash_v2(PASSWORD, &secret, &salt);
    let bare = legacy_hash_bare(PASSWORD, &secret);
    for (hash, salt) in [(&salted, Some(salt.as_str())), (&bare, None)] {
        owner_hashed(&fx, hash, salt)?;
        confirm(&fx, json!({ "password": PASSWORD }))
            .await?
            .assert_ok();
        assert!(hashed_again(&stored_owner(&fx).await?, &secret, salt)?);
    }

    fx.store.fail_password_rehash();
    owner_hashed(&fx, &bare, None)?;
    confirm(&fx, json!({ "password": PASSWORD }))
        .await?
        .assert_ok();
    let kept = stored_owner(&fx).await?;
    assert_eq!((kept.password_hash, kept.password_salt), (Some(bare), None));
    Ok(())
}

/// Five wrong attempts in a session end it; a right one starts the count again.
#[tokio::test]
async fn the_fifth_wrong_attempt_in_a_session_signs_it_out() -> TestResult {
    let fx = world()?;
    owner(&fx, |_| {})?;
    let attempts = format!("reauthentication:attempts:{OWNER_SESSION}");
    for _ in 0..4 {
        confirm(&fx, json!({ "password": "not it" }))
            .await?
            .assert_error(StatusCode::BAD_REQUEST, WRONG_PASSWORD_MESSAGE);
    }
    confirm(&fx, json!({ "password": PASSWORD }))
        .await?
        .assert_ok();
    assert_eq!(fx.state.reauthentication.get(&attempts).await?, None);
    for _ in 0..4 {
        confirm(&fx, json!({ "password": "not it" }))
            .await?
            .assert_error(StatusCode::BAD_REQUEST, WRONG_PASSWORD_MESSAGE);
    }
    assert!(!fx.store.is_session_revoked(OWNER_SESSION).await?);
    confirm(&fx, json!({ "password": "not it" }))
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, SIGNED_OUT_MESSAGE);
    assert!(fx.store.is_session_revoked(OWNER_SESSION).await?);
    assert_eq!(fx.state.reauthentication.get(&attempts).await?, None);

    // A session past its allowance is ended, whatever it answers.
    fx.advance_ms(15 * 60_000);
    fx.state
        .reauthentication
        .set(&attempts, "5".to_string(), Duration::from_secs(60))
        .await?;
    confirm(&fx, json!({ "password": PASSWORD }))
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, SIGNED_OUT_MESSAGE);
    Ok(())
}

/// `proof` sent from the session `session` of `OWNER`'s, which has `already` wrong attempts, at the
/// address `203.0.113.<client>`.
async fn attempt_in(
    fx: &Fixture,
    (session, already): (&str, usize),
    client: u8,
    proof: Value,
) -> Res<Reply> {
    fx.store.open_session(OWNER, session).await?;
    let attempts = format!("reauthentication:attempts:{session}");
    let an_hour = Duration::from_secs(60 * 60);
    let store = &fx.state.reauthentication;
    store.set(&attempts, already.to_string(), an_hour).await?;
    let token = fx.resolver.sign_user_jwt(&UserSessionClaims {
        user_id: OWNER.to_string(),
        session_id: Some(session.to_string()),
        is_master_admin: false,
        exp: None,
    })?;
    let reply = fx
        .post("/api/user/reauthentication")
        .bearer(&token)
        .via_peer(SocketAddr::from(([203, 0, 113, client], 50_000)))
        .header("user-agent", "curl/8.5.0")
        .json(proof)
        .send()
        .await;
    fx.state.after_answer.wait().await;
    reply
}

/// Wrong answers from a session that is signed in are the clearest sign that somebody else has it:
/// its owner is told that it was signed out, when, from where and on which device, and whether a
/// new password would help. Once for each session, and for three of them a day at most.
#[tokio::test]
async fn the_owner_of_a_session_signed_out_for_wrong_attempts_is_told() -> TestResult {
    let mailer = Arc::new(InMemoryAccountMailer::new());
    let outbox = Arc::clone(&mailer);
    let fx = world_with(|state| state.account_mailer = mailer)?;
    owner(&fx, |_| {})?;
    let wrong = json!({ "password": "not it" });
    let session = |number: u8| format!("5e5510{number:02}-bbbb-4bbb-8bbb-bbbbbbbbbbbb");
    let first = session(1);

    for already in 0..4 {
        let reply = attempt_in(&fx, (&first, already), 24, wrong.clone()).await?;
        reply.assert_error(StatusCode::BAD_REQUEST, WRONG_PASSWORD_MESSAGE);
    }
    assert_eq!(outbox.sent_security(), []);
    let reply = attempt_in(&fx, (&first, 4), 24, wrong.clone()).await?;
    reply.assert_error(StatusCode::UNAUTHORIZED, SIGNED_OUT_MESSAGE);
    let told = AccountSecurityMail {
        to: "owner@acme.test".to_string(),
        event: AccountSecurityEvent::SessionSignedOut { has_password: true },
        origin: RequestOriginEmailVars {
            requested_at: "Jan 1, 2026, 12:00 AM UTC".to_string(),
            request_ip_address: "203.0.113.24".to_string(),
            request_location: String::new(),
            request_device: "curl".to_string(),
        },
        language: None,
    };
    assert_eq!(outbox.sent_security(), [told]);

    // The first session is over already. The second and the third are told of, the fourth is not.
    for (number, emails) in [(1, 1), (2, 2), (3, 3), (4, 3)] {
        let reply = attempt_in(&fx, (&session(number), 5), 30 + number, wrong.clone()).await?;
        reply.assert_error(StatusCode::UNAUTHORIZED, SIGNED_OUT_MESSAGE);
        assert!(fx.store.is_session_revoked(&session(number)).await?);
        assert_eq!(outbox.sent_security().len(), emails, "session {number}");
    }

    // The next day they are told again: in their language, and - nobody ever chose a password for
    // this account - of no new one.
    fx.advance_ms(24 * 60 * 60 * 1_000);
    let passkey = Key::new("laptop")?.row("0f000000-0000-4000-8000-0000000000b1", true, 0);
    owner(&fx, |owner| {
        owner.is_password_generated = true;
        owner.webauthn_credentials = vec![passkey];
        owner.language = Some("de".to_string());
    })?;
    let no_signature = json!({ "passkeyCredential": { "id": "bGFwdG9w" } });
    let reply = attempt_in(&fx, (&session(5), 4), 40, no_signature.clone()).await?;
    reply.assert_error(StatusCode::UNAUTHORIZED, SIGNED_OUT_MESSAGE);
    let last = outbox.sent_security().pop().ok_or("nobody was told")?;
    let without_password = AccountSecurityEvent::SessionSignedOut {
        has_password: false,
    };
    assert_eq!(
        (last.event, last.language.as_deref()),
        (without_password, Some("de"))
    );

    // Emails that cannot be counted go out.
    let count = format!("reauthentication:signed-out-emails:{OWNER}");
    let a_day = Duration::from_secs(24 * 60 * 60);
    let store = &fx.state.reauthentication;
    store.set(&count, "many".to_string(), a_day).await?;
    let reply = attempt_in(&fx, (&session(6), 5), 50, no_signature).await?;
    reply.assert_error(StatusCode::UNAUTHORIZED, SIGNED_OUT_MESSAGE);
    assert_eq!(outbox.sent_security().len(), 5);
    Ok(())
}

/// A rate-limit store that cannot be reached.
#[derive(Debug)]
struct Unreachable;

fn down() -> RateLimitStoreError {
    RateLimitStoreError::Unavailable("valkey is down".to_string())
}

#[async_trait]
impl RateLimitStore for Unreachable {
    fn now_ms(&self) -> u64 {
        START_MS
    }

    async fn get_count(&self, _: &str) -> Result<u64, RateLimitStoreError> {
        Err(down())
    }

    async fn increment_by(&self, _: &str, _: u64, _: u64) -> Result<u64, RateLimitStoreError> {
        Err(down())
    }

    async fn decrement_by(&self, _: &str, _: u64, _: u64) -> Result<u64, RateLimitStoreError> {
        Err(down())
    }

    async fn check_and_add_distinct(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
        _: u64,
        _: u64,
        _: u64,
    ) -> Result<DistinctRefusal, RateLimitStoreError> {
        Err(down())
    }

    async fn claim_once(&self, _: &str, _: &str, _: u64) -> Result<bool, RateLimitStoreError> {
        Err(down())
    }
}

/// Node's Reauthentication bucket: ten tries per person and client in
/// fifteen minutes, the prompt's options counted with the confirmations.
/// One that is refused says when the next is taken (#20734).
#[tokio::test]
async fn confirmations_are_counted_per_person_and_client() -> TestResult {
    let fx = world()?;
    owner(&fx, |_| {})?;
    for _ in 0..9 {
        confirm(&fx, json!({}))
            .await?
            .assert_error(StatusCode::BAD_REQUEST, PASSWORD_REQUIRED_MESSAGE);
    }
    prompt(&fx, "Passkey")
        .await?
        .assert_error(StatusCode::BAD_REQUEST, NO_PASSKEY_MESSAGE);
    confirm(&fx, json!({ "password": PASSWORD }))
        .await?
        .assert_refused_for(1..=900, TOO_MANY_ATTEMPTS_MESSAGE);
    prompt(&fx, "Passkey")
        .await?
        .assert_refused_for(1..=900, TOO_MANY_ATTEMPTS_MESSAGE);
    // Another client of the same person, and another person, have their own.
    fx.post("/api/user/reauthentication")
        .by_owner()
        .header("x-forwarded-for", "203.0.113.7")
        .json(json!({ "password": PASSWORD }))
        .send()
        .await?
        .assert_ok();
    fx.post("/api/user/reauthentication")
        .by_owner()
        .via_peer(SocketAddr::from(([198, 51, 100, 1], 50_000)))
        .json(json!({ "password": PASSWORD }))
        .send()
        .await?
        .assert_ok();
    fx.post("/api/user/reauthentication")
        .by_member()
        .json(json!({}))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, SIGN_IN_AGAIN_MESSAGE);
    fx.advance_ms(15 * 60_000);
    confirm(&fx, json!({ "password": PASSWORD }))
        .await?
        .assert_ok();

    let blind = world_with(|state| {
        state.identity_rate_limit = Arc::new(IdentityRateLimit::new(
            Arc::new(Unreachable),
            IdentityRateLimitConfig::default(),
        ));
    })?;
    owner(&blind, |_| {})?;
    confirm(&blind, json!({ "password": PASSWORD }))
        .await?
        .assert_error(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE_MESSAGE);
    prompt(&blind, "Passkey")
        .await?
        .assert_error(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE_MESSAGE);
    Ok(())
}

/// The options for a key's prompt name its kind, and offer only the
/// account's keys of that kind.
#[tokio::test]
async fn a_keys_prompt_names_its_kind_and_offers_the_accounts_keys() -> TestResult {
    let fx = world()?;
    owner(&fx, |_| {})?;
    for body in [
        json!({}),
        json!({ "kind": "passkey" }),
        json!({ "kind": 1 }),
    ] {
        fx.post("/api/user/reauthentication/webauthn-options")
            .by_owner()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, KIND_REQUIRED_MESSAGE);
    }
    prompt(&fx, "SecurityKey")
        .await?
        .assert_error(StatusCode::BAD_REQUEST, NO_SECURITY_KEY_MESSAGE);

    let key = Key::new("phone")?;
    owner(&fx, |owner| {
        owner.webauthn_credentials = vec![key.row("0f000000-0000-4000-8000-0000000000b1", true, 0)];
    })?;
    let reply = prompt(&fx, "Passkey").await?;
    reply.assert_ok();
    assert_not_cached(&reply);
    let challenge = reply.json["options"]["challenge"].clone();
    assert_eq!(
        reply.json,
        json!({ "options": {
            "rpId": HOST,
            "challenge": challenge,
            "allowCredentials": [
                { "id": key.credential_id, "type": "public-key", "transports": ["internal"] },
            ],
            "timeout": 60_000,
            "userVerification": "required",
        }})
    );

    let forgetful = world_with(|state| state.challenges = Arc::new(FailingChallengeStore))?;
    owner(&forgetful, |owner| {
        owner.webauthn_credentials = vec![key.row("0f000000-0000-4000-8000-0000000000b1", true, 0)];
    })?;
    prompt(&forgetful, "Passkey").await?.assert_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        CHALLENGE_STORE_UNAVAILABLE_MESSAGE,
    );
    let answer = key.sign("anything", 1)?;
    confirm(&forgetful, json!({ "passkeyCredential": answer }))
        .await?
        .assert_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            CHALLENGE_STORE_UNAVAILABLE_MESSAGE,
        );

    let nowhere = Fixture::build(
        CoreDomainConfig {
            host: "one uptime".to_string(),
            ..CoreDomainConfig::default()
        },
        |_| {},
    )?;
    owner(&nowhere, |owner| {
        owner.webauthn_credentials = vec![key.row("0f000000-0000-4000-8000-0000000000b1", true, 0)];
    })?;
    // What is wrong with the server's own settings is told in its log.
    let misconfigured = "The server ran into a problem it could not explain, so this did not \
                         finish. Try again in a moment.";
    prompt(&nowhere, "Passkey")
        .await?
        .assert_error(StatusCode::INTERNAL_SERVER_ERROR, misconfigured);
    confirm(
        &nowhere,
        json!({ "passkeyCredential": key.sign("anything", 1)? }),
    )
    .await?
    .assert_error(StatusCode::INTERNAL_SERVER_ERROR, misconfigured);
    Ok(())
}

/// Only a session a person signed in to confirms it's theirs: an API key,
/// the master API key and an anonymous request have none.
#[tokio::test]
async fn only_a_signed_in_session_confirms_its_person() -> TestResult {
    let fx = world()?;
    let routes = [
        ("GET", "/api/user/reauthentication"),
        ("POST", "/api/user/reauthentication"),
        ("POST", "/api/user/reauthentication/webauthn-options"),
    ];
    for (method, uri) in routes {
        call(&fx, method, uri).send().await?.assert_error(
            StatusCode::UNAUTHORIZED,
            "Authentication required. Please sign in to access this resource.",
        );
        for keyed in [
            call(&fx, method, uri).with_api_key().project(PROJECT),
            call(&fx, method, uri).with_master_api_key(),
        ] {
            keyed
                .send()
                .await?
                .assert_error(StatusCode::BAD_REQUEST, NOT_FROM_A_SESSION);
        }
        let ghost = sign(&fx.resolver, NOBODY, false)?;
        let reply = call(&fx, method, uri)
            .bearer(&ghost)
            .json(json!({ "kind": "Passkey" }))
            .send()
            .await?;
        reply.assert_error(StatusCode::NOT_FOUND, "User not found.");
    }
    Ok(())
}

fn call<'a>(fx: &'a Fixture, method: &str, uri: &str) -> Call<'a> {
    if method == "GET" {
        fx.get(uri)
    } else {
        fx.post(uri)
    }
}

/// A store for confirmations whose calls fail on demand.
#[derive(Debug)]
struct Flaky {
    inner: InMemoryReauthenticationStore,
    failing: Mutex<HashSet<&'static str>>,
}

impl Flaky {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: InMemoryReauthenticationStore::new(Arc::new(ManualClock::new(START_MS))),
            failing: Mutex::new(HashSet::new()),
        })
    }

    fn fail(&self, call: &'static str) {
        self.failing.lock().insert(call);
    }

    fn answer(&self, call: &'static str) -> Result<(), DomainError> {
        if self.failing.lock().contains(call) {
            return Err(DomainError::ServiceUnavailable(
                "valkey is down".to_string(),
            ));
        }
        Ok(())
    }
}

#[async_trait]
impl ReauthenticationStore for Flaky {
    async fn get(&self, key: &str) -> Result<Option<String>, DomainError> {
        self.answer("get")?;
        self.inner.get(key).await
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), DomainError> {
        self.answer("set")?;
        self.inner.set(key, value, ttl).await
    }

    async fn increment(&self, key: &str, ttl: Duration) -> Result<u64, DomainError> {
        self.answer("increment")?;
        self.inner.increment(key, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), DomainError> {
        self.answer("delete")?;
        self.inner.delete(key).await
    }
}

/// With its store out of reach nothing is confirmed: Node's 503, except
/// where a confirmation is not what the account confirms with.
#[tokio::test]
async fn a_store_out_of_reach_confirms_nothing() -> TestResult {
    for (call, confirms) in [
        ("get", true),
        ("increment", false),
        ("set", false),
        ("delete", true),
    ] {
        let store = Flaky::new();
        let flaky = Arc::clone(&store) as Arc<dyn ReauthenticationStore>;
        let fx = world_with(|state| state.reauthentication = flaky)?;
        owner(&fx, |_| {})?;
        store.fail(call);
        let reply = confirm(&fx, json!({ "password": PASSWORD })).await?;
        if confirms {
            reply.assert_ok();
        } else {
            reply.assert_error(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE_MESSAGE);
        }
    }

    let store = Flaky::new();
    let flaky = Arc::clone(&store) as Arc<dyn ReauthenticationStore>;
    let fx = world_with(|state| state.reauthentication = flaky)?;
    owner(&fx, |_| {})?;
    store.fail("get");
    fx.get("/api/user/reauthentication")
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE_MESSAGE);
    // Somebody who confirms by signing in again is just not confirmed.
    let member = fx
        .get("/api/user/reauthentication")
        .by_member()
        .send()
        .await?;
    member.assert_ok();
    assert_eq!(member.json["isConfirmed"], json!(false));
    Ok(())
}

/// The in-memory store counts as Valkey's `INCR` does: from one, keeping
/// the first expiry, refusing what is not a count, and forgetting on expiry.
#[tokio::test]
async fn the_in_memory_store_counts_and_forgets_as_valkey_does() -> TestResult {
    let clock = Arc::new(ManualClock::new(START_MS));
    let store =
        InMemoryReauthenticationStore::new(Arc::clone(&clock) as Arc<dyn ou_security::Clock>);
    let minute = Duration::from_secs(60);
    assert_eq!(store.increment("count", minute).await?, 1);
    clock.advance_ms(59_000);
    assert_eq!(
        store.increment("count", Duration::from_secs(3_600)).await?,
        2
    );
    clock.advance_ms(1_000);
    assert_eq!(store.get("count").await?, None);
    store.set("word", "five".to_string(), minute).await?;
    let refused = store.increment("word", minute).await;
    assert!(
        matches!(&refused, Err(DomainError::ServiceUnavailable(message)) if message == "ERR value is not an integer or out of range"),
        "{refused:?}"
    );
    store.delete("word").await?;
    assert_eq!(store.get("word").await?, None);
    Ok(())
}

/// A master admin's change a route outside this crate serves - OneUptime
/// Health's fixes - waits as every master admin change does
/// (`assert_admin_session_confirmed`): never without a session, refused
/// with the code the Admin Dashboard asks on until the session confirmed
/// it's theirs, and let through once it has.
#[tokio::test]
async fn a_master_admin_change_served_outside_waits_until_its_session_confirms() -> TestResult {
    let fx = Fixture::new()?;
    let session = session_of(MASTER);

    let no_session =
        ou_domain_core::assert_admin_session_confirmed(&fx.state, Some(MASTER), None).await;
    assert!(
        matches!(&no_session, Err(DomainError::BadData(message)) if message == "This change can only be made from a session you signed in to, after you confirm it's you. An API key cannot make it."),
        "{no_session:?}"
    );

    let refused =
        ou_domain_core::assert_admin_session_confirmed(&fx.state, Some(MASTER), Some(&session))
            .await;
    let Err(DomainError::Refused { message, details }) = refused else {
        return Err(format!("not refused: {refused:?}").into());
    };
    assert_eq!(
        message,
        "Confirm it's you before you make this change, then try again."
    );
    assert_eq!(details["refusalCode"], json!("reauthentication_required"));
    assert_eq!(details["reauthenticationPurpose"], json!("AdminChange"));

    fx.confirm_master().await?;
    ou_domain_core::assert_admin_session_confirmed(&fx.state, Some(MASTER), Some(&session)).await?;
    // Another session of theirs did not confirm.
    let other = ou_domain_core::assert_admin_session_confirmed(
        &fx.state,
        Some(MASTER),
        Some("5e551010-0000-4000-8000-00000000abcd"),
    )
    .await;
    assert!(
        matches!(&other, Err(DomainError::Refused { .. })),
        "{other:?}"
    );
    Ok(())
}
