//! Passkeys as the routes and `passkeys` take them: signed assertions, the
//! mobile app's hand-off, and keys and stores that refuse.

mod f5_common;

use async_trait::async_trait;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use axum::http::StatusCode;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use f5_common::{cookies_of, user, App, TestResult, HOST};
use ou_auth::passkeys::{
    challenge_keys, generate_registration_options, generate_security_key_authentication_options,
    parse_cose_public_key, ChallengeStore, InMemoryChallengeStore, MobilePasskeyContext,
    MobilePasskeyExchangeRequest, MobilePasskeyLogin, RelyingPartyConfig, StoredWebAuthnCredential,
    PASSKEY_LOGIN_ERROR,
};
use ou_auth::router::{GlobalAuthSettings, IdentityStore};
use ou_auth::{AuthError, HttpProtocol};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Duration;
use uuid::Uuid;

const ORIGIN: &str = "https://oneuptime.example.com";
const PERSON: &str = "3c8e2f4a-5b6d-4e7f-8a9b-0c1d2e3f4a5b";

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
            is_passkey: true,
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
        let client_data =
            json!({ "type": "webauthn.get", "challenge": challenge, "origin": ORIGIN }).to_string();
        let mut auth_data = Sha256::digest(HOST.as_bytes()).to_vec();
        auth_data.push(0x05);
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
    let (status, _, answer) = app
        .post(
            "/api/identity/passkey-login",
            json!({ "data": { "credential": credential } }),
            &[("origin", ORIGIN), ("cookie", cookie.as_str())],
        )
        .await?;
    Ok((status, answer))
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
    let verifier = "v".repeat(64);
    let state = "s".repeat(48);
    let mobile = json!({ "mobileAuth": {
        "codeChallenge": challenge_keys::sha256_b64url(&verifier),
        "codeChallengeMethod": "S256",
        "state": state,
    } });
    let (status, handed) = sign_in(&app, (&authenticator, &account.id), mobile, 2).await?;
    assert_eq!(status, StatusCode::OK);
    // The page sends the app to Node's callback, the code in its query.
    let callback = handed["mobileAuth"]["callbackUrl"]
        .as_str()
        .ok_or("callback")?;
    let code = url::Url::parse(callback)?
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .ok_or("code")?;

    let mut blocked = account.clone();
    blocked.is_blocked = true;
    app.store.upsert_user(blocked).await?;
    let exchange = json!({ "code": code, "codeVerifier": verifier, "state": state });
    let (status, _, _) = app
        .post("/api/identity/mobile-passkey-exchange", exchange, &[])
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = sign_in(&app, (&authenticator, &account.id), json!({}), 3).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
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
    let verifier = "v".repeat(64);
    let state = "s".repeat(48);
    let mobile = json!({ "mobileAuth": {
        "codeChallenge": challenge_keys::sha256_b64url(&verifier),
        "codeChallengeMethod": "S256",
        "state": state,
    } });
    let (status, handed) = sign_in(&app, (&authenticator, &account.id), mobile, 1).await?;
    assert_eq!(status, StatusCode::OK, "{handed}");
    let callback = handed["mobileAuth"]["callbackUrl"]
        .as_str()
        .ok_or("callback")?;
    let code = url::Url::parse(callback)?
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .ok_or("code")?;

    let mut unverified = account.clone();
    unverified.is_email_verified = false;
    app.store.upsert_user(unverified).await?;
    let refused = json!({ "message": PASSKEY_LOGIN_ERROR });
    let exchange = json!({ "code": code, "codeVerifier": verifier, "state": state });
    let (status, _, answer) = app
        .post("/api/identity/mobile-passkey-exchange", exchange, &[])
        .await?;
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
    let verifier = "v".repeat(64);
    let state = "s".repeat(48);
    let mobile = json!({ "mobileAuth": {
        "codeChallenge": challenge_keys::sha256_b64url(&verifier),
        "codeChallengeMethod": "S256",
        "state": state,
    } });
    let (status, handed) = sign_in(&app, (&authenticator, &account.id), mobile, 1).await?;
    assert_eq!(status, StatusCode::OK, "{handed}");
    let callback = handed["mobileAuth"]["callbackUrl"]
        .as_str()
        .ok_or("callback")?;
    let code = url::Url::parse(callback)?
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .ok_or("code")?;

    app.store.set_global_settings(GlobalAuthSettings {
        is_sso_required: true,
        ..GlobalAuthSettings::default()
    });
    let refused = json!({
        "message": "This server requires single sign-on (SSO). Sign in with SSO instead.",
    });
    let exchange = json!({ "code": code, "codeVerifier": verifier, "state": state });
    let (status, _, answer) = app
        .post("/api/identity/mobile-passkey-exchange", exchange, &[])
        .await?;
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
    assert!(create(&store, "u", &context, &http).await.is_err());
    assert!(create(&FullStore, "u", &context, &rp).await.is_err());
    let (_, callback) = create(&store, "u", &context, &rp).await?;
    assert!(callback.starts_with("oneuptime://passkey?code="));

    // A code redeemed: over https only, matching its record, which must
    // name a person by id.
    let exchange = MobilePasskeyLogin::exchange_authorization_code;
    let (code_verifier, state) = ("v".repeat(43), "s".repeat(43));
    let request = |byte: u8| MobilePasskeyExchangeRequest {
        code: URL_SAFE_NO_PAD.encode([byte; 32]),
        code_verifier: code_verifier.clone(),
        state: state.clone(),
    };
    for (byte, user_id) in [(1u8, None), (2, Some("not-an-id")), (3, Some(PERSON))] {
        let mut record = json!({
            "codeChallenge": challenge_keys::sha256_b64url(&code_verifier),
            "codeChallengeMethod": "S256",
            "state": state,
            "serverOrigin": rp.origin,
        });
        if let (Some(user_id), Some(fields)) = (user_id, record.as_object_mut()) {
            fields.insert("userId".to_string(), json!(user_id));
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
    assert_eq!(exchange(&store, &request(3), &rp).await?, PERSON);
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
    a_person_whose_address_is_unverified_signs_in_with_no_passkey,
    while_sso_is_required_only_a_master_admin_signs_in_with_a_passkey,
    the_mobile_hand_off_refuses_what_it_cannot_keep_or_read,
    options_name_each_keys_transports,
);
