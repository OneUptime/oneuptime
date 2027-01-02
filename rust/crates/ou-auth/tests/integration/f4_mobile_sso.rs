//! Mobile SSO hand-off refusals only a store, or a sealed payload, out of the
//! ordinary reaches.

use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ou_auth::oidc::{
    MobileSsoExchangeRequest, MobileSsoHandOff, MobileSsoHandOffRequest, MobileSsoSignIn,
    MOBILE_SSO_SEALING_KEY_LABEL,
};
use ou_auth::passkeys::ChallengeStore;
use ou_auth::AuthError;
use sha2::{Digest, Sha256};
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A store that takes no new entry and hands back `taken` for any one-time code.
#[derive(Debug)]
struct Store {
    taken: Option<String>,
}

#[async_trait::async_trait]
impl ChallengeStore for Store {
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
        Ok(self.taken.clone())
    }

    async fn take_if_equals(&self, _key: &str, _expected: &str) -> Result<bool, AuthError> {
        Ok(false)
    }
}

const USER_ID: &str = "6f1b8c2e-3d4a-4b5c-8d6e-7f8091a2b3c4";

fn sign_in() -> MobileSsoSignIn {
    MobileSsoSignIn {
        access_token: "a".to_string(),
        refresh_token: "r".to_string(),
        refresh_token_expires_at: "2026-06-01T12:00:00Z".to_string(),
        user_id: USER_ID.to_string(),
        email: "ada@example.com".to_string(),
        name: "Ada".to_string(),
        is_master_admin: false,
        global_sso_token: None,
        sso_token: None,
        project_id: None,
    }
}

fn request() -> MobileSsoHandOffRequest {
    MobileSsoHandOffRequest {
        code_challenge: "c".repeat(43),
        code_challenge_method: "S256".to_string(),
        state: "s".repeat(43),
    }
}

/// A flow or code the store does not take (one already there) is refused.
#[tokio::test]
async fn a_hand_off_the_store_does_not_take_is_refused() -> TestResult {
    let store = Store { taken: None };
    assert!(MobileSsoHandOff::start_flow(&store, &request())
        .await
        .is_err());
    let server = "https://oneuptime.example.com";
    let create = MobileSsoHandOff::create_authorization_code;
    let ttl = Duration::from_secs(120);
    let created = create(&store, &request(), &sign_in(), server, ttl).await;
    assert!(created.is_err());
    Ok(())
}

/// A code whose stored entry is not JSON, holds nothing sealed, or seals
/// something other than a sign-in is refused; an error link names only what
/// there is.
#[tokio::test]
async fn a_code_that_does_not_hold_a_sealed_sign_in_is_refused() -> TestResult {
    let code = "k".repeat(43);
    let exchange = MobileSsoExchangeRequest {
        code: code.clone(),
        code_verifier: "v".repeat(43),
        state: "s".repeat(43),
    };
    let malformed = MobileSsoExchangeRequest {
        code: "short".to_string(),
        ..exchange.clone()
    };
    let none = Store { taken: None };
    assert!(
        MobileSsoHandOff::exchange_authorization_code(&none, &malformed)
            .await
            .is_err()
    );
    assert!(
        MobileSsoHandOff::exchange_authorization_code(&none, &exchange)
            .await
            .is_err()
    );
    // A sealed sign-in counts only for a user ID that is a UUID.
    for (user_id, taken) in [("not-a-uuid", false), (USER_ID, true)] {
        let sealed = MobileSsoHandOff::seal(
            &code,
            &MobileSsoSignIn {
                user_id: user_id.to_string(),
                ..sign_in()
            },
        )?;
        let store = Store {
            taken: Some(serde_json::json!({ "sealed": sealed }).to_string()),
        };
        let exchanged = MobileSsoHandOff::exchange_authorization_code(&store, &exchange).await;
        assert_eq!(exchanged.is_ok(), taken, "{user_id}");
    }
    for taken in ["{bad", r#"{"state":"x"}"#] {
        let store = Store {
            taken: Some(taken.to_string()),
        };
        let exchanged = MobileSsoHandOff::exchange_authorization_code(&store, &exchange).await;
        assert!(exchanged.is_err(), "{taken}");
    }

    let key_bytes = Sha256::digest(format!("{MOBILE_SSO_SEALING_KEY_LABEL}{code}"));
    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &key_bytes[..])?);
    let iv = [7u8; 12];
    let mut sealed = b"not a sign-in".to_vec();
    let tag = key.seal_in_place_separate_tag(
        Nonce::assume_unique_for_key(iv),
        Aad::empty(),
        &mut sealed,
    )?;
    let packed = [iv.as_slice(), tag.as_ref(), &sealed].concat();
    assert!(MobileSsoHandOff::unseal(&code, &URL_SAFE_NO_PAD.encode(packed)).is_err());

    assert!(!MobileSsoHandOff::build_error_url("access_denied", None).contains("errorDescription"));
    Ok(())
}
