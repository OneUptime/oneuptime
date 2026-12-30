//! Confirming it's you with a key: the options keep a challenge for the
//! session as Node keeps it, and only the stored key's signature over it
//! confirms, checked as Node's `verifyReauthentication` and
//! `@simplewebauthn/server` check it.

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ou_auth::passkeys::{
    challenge_keys, ChallengeStore, FailingChallengeStore, InMemoryChallengeStore,
    RelyingPartyConfig, StoredWebAuthnCredential,
};
use ou_auth::reauthentication::{
    generate_webauthn_options, verify_webauthn_assertion, ReauthenticationWebAuthnKind,
    KIND_REQUIRED_MESSAGE, NO_PASSKEY_MESSAGE, NO_SECURITY_KEY_MESSAGE,
    PASSKEY_NOT_ACCEPTED_MESSAGE, REAUTHENTICATION_WEBAUTHN_TIMEOUT_MS,
    SECURITY_KEY_NOT_ACCEPTED_MESSAGE,
};
use ou_auth::{AuthError, HttpProtocol};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::error::Error;
use std::time::Duration;
use ReauthenticationWebAuthnKind::{Passkey, SecurityKey};

type TestResult = Result<(), Box<dyn Error>>;

const HOST: &str = "oneuptime.example.com";
const ORIGIN: &str = "https://oneuptime.example.com";
const PERSON: &str = "5b1f0c6e-3a2d-4c8b-9e7f-1a2b3c4d5e6f";
const SOMEONE_ELSE: &str = "8c2d4e6f-1a3b-4c5d-8e7f-9a0b1c2d3e4f";
const SESSION: &str = "7d3e9a1b-2c4f-4e6a-8b0d-9f1e2d3c4b5a";
const OTHER_SESSION: &str = "1e2d3c4b-5a69-4788-9a0b-c1d2e3f4a5b6";

/// User present.
const UP: u8 = 0x01;
/// User verified.
const UV: u8 = 0x04;
/// Backup eligible.
const BE: u8 = 0x08;
/// Backed up.
const BS: u8 = 0x10;

/// An authenticator holding one ES256 key.
struct Key {
    pair: EcdsaKeyPair,
    credential_id: String,
}

impl Key {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let alg = &ECDSA_P256_SHA256_ASN1_SIGNING;
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(alg, &SystemRandom::new()).map_err(|_| "key")?;
        let pair = EcdsaKeyPair::from_pkcs8(alg, pkcs8.as_ref()).map_err(|_| "key")?;
        Ok(Self {
            pair,
            credential_id: URL_SAFE_NO_PAD.encode(name),
        })
    }

    /// The key as `user_id`'s account keeps it: its public key in COSE.
    fn credential(
        &self,
        user_id: &str,
        is_passkey: impl Into<Option<bool>>,
        counter: u32,
    ) -> StoredWebAuthnCredential {
        let point = self.pair.public_key().as_ref();
        let mut cose = vec![0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20];
        cose.extend(point.iter().skip(1).take(32));
        cose.extend([0x22, 0x58, 0x20]);
        cose.extend(point.iter().skip(33));
        StoredWebAuthnCredential {
            id: format!("row-{}", self.credential_id),
            user_id: user_id.to_string(),
            credential_id: self.credential_id.clone(),
            public_key_cose_b64: URL_SAFE_NO_PAD.encode(cose),
            counter,
            is_passkey: is_passkey.into(),
            name: "Phone".to_string(),
            transports: vec!["internal".to_string()],
        }
    }

    /// The browser's `AuthenticationResponseJSON` for `ceremony`, signed by this key.
    fn answer(&self, ceremony: &Ceremony) -> Result<Value, Box<dyn Error>> {
        let mut client_data = json!({
            "type": ceremony.kind,
            "challenge": ceremony.challenge,
            "origin": ceremony.origin,
        });
        if let Some(binding) = &ceremony.token_binding {
            client_data["tokenBinding"] = binding.clone();
        }
        let client_data = client_data.to_string();
        let mut authenticator_data = Sha256::digest(ceremony.rp_id.as_bytes()).to_vec();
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
}

/// What an authenticator signs.
struct Ceremony {
    kind: &'static str,
    challenge: String,
    origin: &'static str,
    rp_id: &'static str,
    flags: u8,
    counter: u32,
    token_binding: Option<Value>,
}

impl Ceremony {
    /// A user-verified `webauthn.get` of `challenge` at OneUptime, its count 1.
    fn of(challenge: &str) -> Self {
        Self {
            kind: "webauthn.get",
            challenge: challenge.to_string(),
            origin: ORIGIN,
            rp_id: HOST,
            flags: UP | UV,
            counter: 1,
            token_binding: None,
        }
    }
}

/// A challenge store and OneUptime's relying party.
struct Identity {
    store: InMemoryChallengeStore,
    rp: RelyingPartyConfig,
}

impl Identity {
    fn new() -> Result<Self, AuthError> {
        Ok(Self {
            store: InMemoryChallengeStore::new(),
            rp: RelyingPartyConfig::from_host(HttpProtocol::Https, HOST)?,
        })
    }

    /// The options for `PERSON`'s session.
    async fn options(
        &self,
        kind: ReauthenticationWebAuthnKind,
        credentials: &[StoredWebAuthnCredential],
    ) -> Result<Value, AuthError> {
        generate_webauthn_options(&self.store, &self.rp, SESSION, PERSON, kind, credentials).await
    }

    /// The challenge of a new prompt for `PERSON`'s session.
    async fn challenge(
        &self,
        kind: ReauthenticationWebAuthnKind,
        credentials: &[StoredWebAuthnCredential],
    ) -> Result<String, Box<dyn Error>> {
        let options = self.options(kind, credentials).await?;
        Ok(options["challenge"]
            .as_str()
            .ok_or("challenge")?
            .to_string())
    }

    /// Whether `answer` confirms `PERSON`'s session.
    async fn verify(
        &self,
        kind: ReauthenticationWebAuthnKind,
        credentials: &[StoredWebAuthnCredential],
        answer: &Value,
    ) -> Result<StoredWebAuthnCredential, AuthError> {
        verify_webauthn_assertion(
            &self.store,
            &self.rp,
            SESSION,
            PERSON,
            kind,
            credentials,
            answer,
        )
        .await
    }
}

/// The message of a `BadData` refusal, or what came instead.
fn refusal<T: std::fmt::Debug>(result: Result<T, AuthError>) -> String {
    match result {
        Err(AuthError::BadData(message)) => message,
        other => format!("not a refusal: {other:?}"),
    }
}

#[tokio::test]
async fn the_keys_signature_over_the_sessions_challenge_confirms_and_counts() -> TestResult {
    let identity = Identity::new()?;
    let key = Key::new("passkey")?;
    let credentials = [key.credential(PERSON, true, 0)];

    let options = identity.options(Passkey, &credentials).await?;
    let challenge = options["challenge"].as_str().ok_or("challenge")?;
    // `generateAuthenticationOptions`' answer, its default timeout kept.
    assert_eq!(
        options,
        json!({
            "rpId": HOST,
            "challenge": challenge,
            "allowCredentials": [
                { "id": key.credential_id, "type": "public-key", "transports": ["internal"] }
            ],
            "timeout": REAUTHENTICATION_WEBAUTHN_TIMEOUT_MS,
            "userVerification": "required",
        })
    );
    assert_eq!(URL_SAFE_NO_PAD.decode(challenge)?.len(), 32);

    let answer = key.answer(&Ceremony::of(challenge))?;
    let confirmed = identity.verify(Passkey, &credentials, &answer).await?;
    assert_eq!(
        confirmed,
        StoredWebAuthnCredential {
            counter: 1,
            ..credentials[0].clone()
        }
    );
    Ok(())
}

#[tokio::test]
async fn the_challenge_is_kept_for_the_session_as_node_keeps_it() -> TestResult {
    let identity = Identity::new()?;
    let key = Key::new("security-key")?;
    let credentials = [key.credential(PERSON, false, 0)];

    let challenge = identity.challenge(SecurityKey, &credentials).await?;
    let kept = identity
        .store
        .take(&challenge_keys::reauthentication(SESSION))
        .await?
        .ok_or("nothing kept")?;
    assert_eq!(
        serde_json::from_str::<Value>(&kept)?,
        json!({ "challenge": challenge, "kind": "SecurityKey", "userId": PERSON })
    );

    // A prompt Node opened is answered here.
    let node_kept = json!({ "challenge": "opened-by-node", "kind": "Passkey", "userId": PERSON });
    let passkeys = [key.credential(PERSON, true, 0)];
    identity
        .store
        .set(
            &challenge_keys::reauthentication(SESSION),
            node_kept.to_string(),
            Duration::from_secs(60),
        )
        .await?;
    let answer = key.answer(&Ceremony::of("opened-by-node"))?;
    identity.verify(Passkey, &passkeys, &answer).await?;
    Ok(())
}

#[tokio::test]
async fn a_credential_id_alone_does_not_confirm() -> TestResult {
    let identity = Identity::new()?;
    let key = Key::new("passkey")?;
    let credentials = [key.credential(PERSON, true, 0)];

    for answer in [
        json!({ "id": key.credential_id, "rawId": key.credential_id, "type": "public-key" }),
        json!(key.credential_id),
        json!([key.credential_id]),
        json!({ "webauthnCredentialId": key.credential_id }),
    ] {
        identity.challenge(Passkey, &credentials).await?;
        assert_eq!(
            refusal(identity.verify(Passkey, &credentials, &answer).await),
            PASSKEY_NOT_ACCEPTED_MESSAGE
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_challenge_is_spent_by_whatever_answers_it() -> TestResult {
    let identity = Identity::new()?;
    let key = Key::new("passkey")?;
    let impostor = Key::new("passkey")?;
    let credentials = [key.credential(PERSON, true, 0)];

    // No prompt, no challenge.
    let unasked = key.answer(&Ceremony::of("never-issued"))?;
    assert_eq!(
        refusal(identity.verify(Passkey, &credentials, &unasked).await),
        PASSKEY_NOT_ACCEPTED_MESSAGE
    );

    // Another key's signature, under this credential's ID, is refused, and
    // spends the challenge the key's own answer would then have met.
    let challenge = identity.challenge(Passkey, &credentials).await?;
    let forged = impostor.answer(&Ceremony::of(&challenge))?;
    assert_eq!(
        refusal(identity.verify(Passkey, &credentials, &forged).await),
        PASSKEY_NOT_ACCEPTED_MESSAGE
    );
    let late = key.answer(&Ceremony::of(&challenge))?;
    assert_eq!(
        refusal(identity.verify(Passkey, &credentials, &late).await),
        PASSKEY_NOT_ACCEPTED_MESSAGE
    );

    // An answer that confirmed cannot be replayed.
    let challenge = identity.challenge(Passkey, &credentials).await?;
    let answer = key.answer(&Ceremony::of(&challenge))?;
    identity.verify(Passkey, &credentials, &answer).await?;
    assert_eq!(
        refusal(identity.verify(Passkey, &credentials, &answer).await),
        PASSKEY_NOT_ACCEPTED_MESSAGE
    );
    Ok(())
}

#[tokio::test]
async fn the_answer_is_for_this_challenge_origin_and_relying_party() -> TestResult {
    let identity = Identity::new()?;
    let key = Key::new("passkey")?;
    let credentials = [key.credential(PERSON, true, 0)];

    let wrong: [fn(&mut Ceremony); 4] = [
        |c| c.challenge = "another-challenge".to_string(),
        |c| c.origin = "https://oneuptime.example.com.evil.test",
        |c| c.rp_id = "evil.test",
        |c| c.kind = "webauthn.create",
    ];
    for change in wrong {
        let mut ceremony = Ceremony::of(&identity.challenge(Passkey, &credentials).await?);
        change(&mut ceremony);
        let answer = key.answer(&ceremony)?;
        assert_eq!(
            refusal(identity.verify(Passkey, &credentials, &answer).await),
            PASSKEY_NOT_ACCEPTED_MESSAGE
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_passkey_verifies_its_person_and_any_key_its_presence() -> TestResult {
    let identity = Identity::new()?;
    let key = Key::new("passkey")?;
    let credentials = [key.credential(PERSON, true, 0)];

    // A passkey on its own must have checked its person, and anything must
    // have seen one.
    for flags in [UP, UV, 0] {
        let mut ceremony = Ceremony::of(&identity.challenge(Passkey, &credentials).await?);
        ceremony.flags = flags;
        let answer = key.answer(&ceremony)?;
        assert_eq!(
            refusal(identity.verify(Passkey, &credentials, &answer).await),
            PASSKEY_NOT_ACCEPTED_MESSAGE,
            "flags {flags:#04x}"
        );
    }

    // The second step only prefers it, as sign-in's second step does.
    let options = identity.options(SecurityKey, &credentials).await?;
    assert_eq!(options["userVerification"], "preferred");
    let mut ceremony = Ceremony::of(options["challenge"].as_str().ok_or("challenge")?);
    ceremony.flags = UP;
    let confirmed = identity
        .verify(SecurityKey, &credentials, &key.answer(&ceremony)?)
        .await?;
    assert_eq!(confirmed.counter, 1);

    let mut ceremony = Ceremony::of(&identity.challenge(SecurityKey, &credentials).await?);
    ceremony.flags = UV;
    let answer = key.answer(&ceremony)?;
    assert_eq!(
        refusal(identity.verify(SecurityKey, &credentials, &answer).await),
        SECURITY_KEY_NOT_ACCEPTED_MESSAGE
    );
    Ok(())
}

#[tokio::test]
async fn a_key_that_cannot_be_backed_up_never_says_it_was() -> TestResult {
    let identity = Identity::new()?;
    let key = Key::new("passkey")?;
    let credentials = [key.credential(PERSON, true, 0)];

    let mut ceremony = Ceremony::of(&identity.challenge(Passkey, &credentials).await?);
    ceremony.flags = UP | UV | BS;
    let answer = key.answer(&ceremony)?;
    assert_eq!(
        refusal(identity.verify(Passkey, &credentials, &answer).await),
        PASSKEY_NOT_ACCEPTED_MESSAGE
    );

    // A synced passkey, eligible and backed up, confirms.
    let mut ceremony = Ceremony::of(&identity.challenge(Passkey, &credentials).await?);
    ceremony.flags = UP | UV | BE | BS;
    identity
        .verify(Passkey, &credentials, &key.answer(&ceremony)?)
        .await?;
    Ok(())
}

#[tokio::test]
async fn the_sign_count_must_pass_the_stored_one() -> TestResult {
    let identity = Identity::new()?;
    let key = Key::new("passkey")?;
    let counted = [key.credential(PERSON, true, 5)];

    for count in [4, 5] {
        let mut ceremony = Ceremony::of(&identity.challenge(Passkey, &counted).await?);
        ceremony.counter = count;
        let answer = key.answer(&ceremony)?;
        assert_eq!(
            refusal(identity.verify(Passkey, &counted, &answer).await),
            PASSKEY_NOT_ACCEPTED_MESSAGE,
            "count {count}"
        );
    }
    let mut ceremony = Ceremony::of(&identity.challenge(Passkey, &counted).await?);
    ceremony.counter = 6;
    let answer = key.answer(&ceremony)?;
    assert_eq!(
        identity.verify(Passkey, &counted, &answer).await?.counter,
        6
    );

    // An authenticator that keeps no count answers 0, every time.
    let uncounted = [key.credential(PERSON, true, 0)];
    let mut ceremony = Ceremony::of(&identity.challenge(Passkey, &uncounted).await?);
    ceremony.counter = 0;
    let answer = key.answer(&ceremony)?;
    assert_eq!(
        identity.verify(Passkey, &uncounted, &answer).await?.counter,
        0
    );
    Ok(())
}

#[tokio::test]
async fn a_challenge_answers_only_its_session_account_and_kind() -> TestResult {
    let identity = Identity::new()?;
    let key = Key::new("passkey")?;
    let credentials = [key.credential(PERSON, true, 0)];

    // Another session of the same person's has nothing to answer, and
    // leaves this session's challenge where it was.
    let challenge = identity.challenge(Passkey, &credentials).await?;
    let answer = key.answer(&Ceremony::of(&challenge))?;
    let elsewhere = verify_webauthn_assertion(
        &identity.store,
        &identity.rp,
        OTHER_SESSION,
        PERSON,
        Passkey,
        &credentials,
        &answer,
    )
    .await;
    assert_eq!(refusal(elsewhere), PASSKEY_NOT_ACCEPTED_MESSAGE);
    identity.verify(Passkey, &credentials, &answer).await?;

    // A challenge kept for this session but issued to another account.
    let theirs = Key::new("their-passkey")?;
    let their_credentials = [theirs.credential(SOMEONE_ELSE, true, 0)];
    let options = generate_webauthn_options(
        &identity.store,
        &identity.rp,
        SESSION,
        SOMEONE_ELSE,
        Passkey,
        &their_credentials,
    )
    .await?;
    let answer = key.answer(&Ceremony::of(
        options["challenge"].as_str().ok_or("challenge")?,
    ))?;
    assert_eq!(
        refusal(identity.verify(Passkey, &credentials, &answer).await),
        PASSKEY_NOT_ACCEPTED_MESSAGE
    );

    // A challenge for one kind answers for no other.
    let challenge = identity.challenge(SecurityKey, &credentials).await?;
    let answer = key.answer(&Ceremony::of(&challenge))?;
    assert_eq!(
        refusal(identity.verify(Passkey, &credentials, &answer).await),
        PASSKEY_NOT_ACCEPTED_MESSAGE
    );
    let challenge = identity.challenge(Passkey, &credentials).await?;
    let answer = key.answer(&Ceremony::of(&challenge))?;
    assert_eq!(
        refusal(identity.verify(SecurityKey, &credentials, &answer).await),
        SECURITY_KEY_NOT_ACCEPTED_MESSAGE
    );
    Ok(())
}

#[tokio::test]
async fn a_key_for_the_second_step_only_does_not_confirm_alone() -> TestResult {
    let identity = Identity::new()?;
    let passkey = Key::new("passkey")?;
    let security_key = Key::new("security-key")?;
    let second_step_only = [security_key.credential(PERSON, false, 0)];

    assert_eq!(
        refusal(identity.options(Passkey, &second_step_only).await),
        NO_PASSKEY_MESSAGE
    );

    // Not offered for a passkey's prompt, and not accepted on one.
    let both = [
        passkey.credential(PERSON, true, 0),
        security_key.credential(PERSON, false, 0),
    ];
    let options = identity.options(Passkey, &both).await?;
    assert_eq!(
        options["allowCredentials"],
        json!([{ "id": passkey.credential_id, "type": "public-key", "transports": ["internal"] }])
    );
    let answer = security_key.answer(&Ceremony::of(
        options["challenge"].as_str().ok_or("challenge")?,
    ))?;
    assert_eq!(
        refusal(identity.verify(Passkey, &both, &answer).await),
        PASSKEY_NOT_ACCEPTED_MESSAGE
    );

    // It is the second step.
    let options = identity.options(SecurityKey, &both).await?;
    let offered: Vec<&Value> = options["allowCredentials"]
        .as_array()
        .ok_or("offered")?
        .iter()
        .map(|offer| &offer["id"])
        .collect();
    assert_eq!(
        offered,
        [
            &json!(passkey.credential_id),
            &json!(security_key.credential_id)
        ]
    );
    let answer = security_key.answer(&Ceremony::of(
        options["challenge"].as_str().ok_or("challenge")?,
    ))?;
    let confirmed = identity.verify(SecurityKey, &both, &answer).await?;
    assert_eq!(confirmed.credential_id, security_key.credential_id);

    // One of which nobody recorded what it was registered as may be a passkey (#17003).
    let older = [security_key.credential(PERSON, None, 0)];
    let challenge = identity.challenge(Passkey, &older).await?;
    let answer = security_key.answer(&Ceremony::of(&challenge))?;
    let confirmed = identity.verify(Passkey, &older, &answer).await?;
    assert_eq!((confirmed.is_passkey, confirmed.counter), (None, 1));
    Ok(())
}

#[tokio::test]
async fn another_accounts_key_is_neither_offered_nor_accepted() -> TestResult {
    let identity = Identity::new()?;
    let mine = Key::new("mine")?;
    let theirs = Key::new("theirs")?;

    let only_theirs = [theirs.credential(SOMEONE_ELSE, true, 0)];
    assert_eq!(
        refusal(identity.options(Passkey, &only_theirs).await),
        NO_PASSKEY_MESSAGE
    );

    let both = [
        mine.credential(PERSON, true, 0),
        theirs.credential(SOMEONE_ELSE, true, 0),
    ];
    let options = identity.options(Passkey, &both).await?;
    assert_eq!(
        options["allowCredentials"].as_array().map(Vec::len),
        Some(1)
    );
    let answer = theirs.answer(&Ceremony::of(
        options["challenge"].as_str().ok_or("challenge")?,
    ))?;
    assert_eq!(
        refusal(identity.verify(Passkey, &both, &answer).await),
        PASSKEY_NOT_ACCEPTED_MESSAGE
    );
    Ok(())
}

#[tokio::test]
async fn an_answer_not_shaped_as_the_browser_sends_it_is_refused() -> TestResult {
    let identity = Identity::new()?;
    let key = Key::new("passkey")?;
    let credentials = [key.credential(PERSON, true, 0)];

    let misshapen: [fn(&mut Value); 11] = [
        |a| a["id"] = json!(""),
        |a| a["id"] = json!(7),
        |a| a["rawId"] = json!("c29tZXRoaW5nLWVsc2U"),
        |a| a["type"] = json!("password"),
        |a| a["response"] = json!("signed"),
        |a| a["response"]["clientDataJSON"] = Value::Null,
        |a| a["response"]["authenticatorData"] = json!(37),
        |a| a["response"]["signature"] = Value::Null,
        |a| a["response"]["userHandle"] = json!({ "id": PERSON }),
        |a| a["response"]["userHandle"] = json!(7),
        |a| a["response"]["userHandle"] = json!(true),
    ];
    for change in misshapen {
        let challenge = identity.challenge(Passkey, &credentials).await?;
        let mut answer = key.answer(&Ceremony::of(&challenge))?;
        change(&mut answer);
        assert_eq!(
            refusal(identity.verify(Passkey, &credentials, &answer).await),
            PASSKEY_NOT_ACCEPTED_MESSAGE,
            "{answer}"
        );
    }

    // A user handle is text when there is one; nothing at all is no handle.
    for handle in [
        json!(URL_SAFE_NO_PAD.encode(PERSON)),
        json!(""),
        json!(0),
        json!(false),
        Value::Null,
    ] {
        let challenge = identity.challenge(Passkey, &credentials).await?;
        let mut answer = key.answer(&Ceremony::of(&challenge))?;
        answer["response"]["userHandle"] = handle;
        identity.verify(Passkey, &credentials, &answer).await?;
    }
    Ok(())
}

#[tokio::test]
async fn padded_base64url_is_read_as_the_browser_meant_it() -> TestResult {
    let identity = Identity::new()?;
    let key = Key::new("passkey")?;
    let credentials = [key.credential(PERSON, true, 0)];

    let challenge = identity.challenge(Passkey, &credentials).await?;
    let mut answer = key.answer(&Ceremony::of(&challenge))?;
    for field in ["clientDataJSON", "authenticatorData", "signature"] {
        let unpadded = answer["response"][field].as_str().ok_or("field")?;
        let padded = format!("{unpadded}{}", "=".repeat((4 - unpadded.len() % 4) % 4));
        answer["response"][field] = json!(padded);
    }
    identity.verify(Passkey, &credentials, &answer).await?;
    Ok(())
}

#[tokio::test]
async fn a_token_binding_says_a_status_the_specification_knows() -> TestResult {
    let identity = Identity::new()?;
    let key = Key::new("passkey")?;
    let credentials = [key.credential(PERSON, true, 0)];

    for binding in [
        json!({ "status": "present", "id": "abc" }),
        json!({ "status": "supported" }),
        json!({ "status": "notSupported" }),
        json!(false),
        json!(0),
        json!(""),
    ] {
        let mut ceremony = Ceremony::of(&identity.challenge(Passkey, &credentials).await?);
        ceremony.token_binding = Some(binding.clone());
        identity
            .verify(Passkey, &credentials, &key.answer(&ceremony)?)
            .await
            .map_err(|e| format!("{binding}: {e}"))?;
    }
    for binding in [
        json!({ "status": "revoked" }),
        json!({}),
        json!("present"),
        json!(["present"]),
        json!(true),
    ] {
        let mut ceremony = Ceremony::of(&identity.challenge(Passkey, &credentials).await?);
        ceremony.token_binding = Some(binding.clone());
        assert_eq!(
            refusal(
                identity
                    .verify(Passkey, &credentials, &key.answer(&ceremony)?)
                    .await
            ),
            PASSKEY_NOT_ACCEPTED_MESSAGE,
            "{binding}"
        );
    }

    // Client data that is not base64url at all is refused by the verification.
    let challenge = identity.challenge(Passkey, &credentials).await?;
    let mut answer = key.answer(&Ceremony::of(&challenge))?;
    answer["response"]["clientDataJSON"] = json!("not base64url!");
    assert_eq!(
        refusal(identity.verify(Passkey, &credentials, &answer).await),
        PASSKEY_NOT_ACCEPTED_MESSAGE
    );
    Ok(())
}

#[tokio::test]
async fn authenticator_data_too_short_for_flags_is_refused() -> TestResult {
    let identity = Identity::new()?;
    let key = Key::new("passkey")?;
    let credentials = [key.credential(PERSON, true, 0)];

    for short in [URL_SAFE_NO_PAD.encode([0u8; 20]), "@@@@".to_string()] {
        let challenge = identity.challenge(Passkey, &credentials).await?;
        let mut answer = key.answer(&Ceremony::of(&challenge))?;
        answer["response"]["authenticatorData"] = json!(short);
        assert_eq!(
            refusal(identity.verify(Passkey, &credentials, &answer).await),
            PASSKEY_NOT_ACCEPTED_MESSAGE
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_kept_challenge_that_is_not_one_of_these_does_not_answer() -> TestResult {
    let identity = Identity::new()?;
    let key = Key::new("passkey")?;
    let credentials = [key.credential(PERSON, true, 0)];
    let answer = key.answer(&Ceremony::of("kept"))?;

    for kept in [
        "not json".to_string(),
        json!({ "challenge": "kept", "userId": PERSON }).to_string(),
        json!({ "challenge": "kept", "kind": "Passkey" }).to_string(),
        json!({ "challenge": "", "userId": PERSON, "kind": "Passkey" }).to_string(),
        json!({ "challenge": 7, "userId": PERSON, "kind": "Passkey" }).to_string(),
        json!({ "challenge": "kept", "userId": PERSON, "kind": "passkey" }).to_string(),
    ] {
        identity
            .store
            .set(
                &challenge_keys::reauthentication(SESSION),
                kept.clone(),
                Duration::from_secs(60),
            )
            .await?;
        assert_eq!(
            refusal(identity.verify(Passkey, &credentials, &answer).await),
            PASSKEY_NOT_ACCEPTED_MESSAGE,
            "{kept}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn options_need_a_key_of_their_kind_and_name_its_transports_if_kept() -> TestResult {
    let identity = Identity::new()?;
    assert_eq!(
        refusal(identity.options(Passkey, &[]).await),
        NO_PASSKEY_MESSAGE
    );
    assert_eq!(
        refusal(identity.options(SecurityKey, &[]).await),
        NO_SECURITY_KEY_MESSAGE
    );

    let key = Key::new("usb-key")?;
    let mut credential = key.credential(PERSON, false, 0);
    credential.transports.clear();
    let options = identity.options(SecurityKey, &[credential]).await?;
    assert_eq!(
        options["allowCredentials"],
        json!([{ "id": key.credential_id, "type": "public-key" }])
    );
    Ok(())
}

#[tokio::test]
async fn a_challenge_store_that_cannot_answer_is_not_a_refusal() -> TestResult {
    let rp = RelyingPartyConfig::from_host(HttpProtocol::Https, HOST)?;
    let key = Key::new("passkey")?;
    let credentials = [key.credential(PERSON, true, 0)];

    let options = generate_webauthn_options(
        &FailingChallengeStore,
        &rp,
        SESSION,
        PERSON,
        Passkey,
        &credentials,
    )
    .await;
    assert!(
        matches!(options, Err(AuthError::ServiceUnavailable(_))),
        "{options:?}"
    );

    let answer = key.answer(&Ceremony::of("kept"))?;
    let verified = verify_webauthn_assertion(
        &FailingChallengeStore,
        &rp,
        SESSION,
        PERSON,
        Passkey,
        &credentials,
        &answer,
    )
    .await;
    assert!(
        matches!(verified, Err(AuthError::ServiceUnavailable(_))),
        "{verified:?}"
    );
    Ok(())
}

#[test]
fn kind_is_read_and_written_as_node_writes_it() {
    let read = ReauthenticationWebAuthnKind::from_wire;
    assert_eq!(read(&json!("Passkey")), Some(Passkey));
    assert_eq!(read(&json!("SecurityKey")), Some(SecurityKey));
    assert_eq!(read(&json!("passkey")), None);
    assert_eq!(read(&json!(1)), None);
    assert_eq!(read(&Value::Null), None);
    assert_eq!(Passkey.as_str(), "Passkey");
    assert_eq!(SecurityKey.as_str(), "SecurityKey");
    assert_eq!(
        KIND_REQUIRED_MESSAGE,
        "Say which key to use: SecurityKey or Passkey (kind)."
    );
}
