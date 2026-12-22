//! Confirming it's you with a key (Node's `Utils/Reauthentication`, #10155):
//! what `UserAPI`'s `/user/reauthentication` routes need from Identity.
//!
//! - [`generate_webauthn_options`] is `UserWebAuthnService.generateReauthenticationOptions`.
//! - [`verify_webauthn_assertion`] is `UserWebAuthnService.verifyReauthentication`,
//!   with the checks `@simplewebauthn/server`'s `verifyAuthenticationResponse` makes.
//!
//! A credential ID proves nothing: the options hand it to whoever asks
//! (`allowCredentials`). Only the key's signature over the session's
//! challenge does, and a challenge answers once.
//!
//! The challenge is kept as Node keeps it - `{ challenge, kind, userId }`
//! under `webauthn-reauthentication-<sessionId>`, for five minutes - so a
//! prompt one runtime opened can be answered to the other.

use crate::passkeys::{
    challenge_keys, generate_webauthn_challenge, verify_authentication_assertion,
    AuthenticationAssertionPayload, ChallengeStore, RelyingPartyConfig, StoredWebAuthnCredential,
    UserVerificationPolicy, WEBAUTHN_CHALLENGE_TTL,
};
use crate::request_origin::REAUTHENTICATION_WINDOW_IN_MINUTES;
use crate::AuthError;
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

/// Cache key prefix where `Reauthentication` keeps a session's in-place
/// confirmation (`reauthentication:confirmed:<sessionId>`, #13891).
pub const REAUTHENTICATION_CONFIRMED_KEY_PREFIX: &str = "reauthentication:confirmed:";

/// Cache key storing a session's in-place reauthentication confirmation.
pub fn reauthentication_confirmed_key(session_id: &str) -> String {
    format!(
        "{REAUTHENTICATION_CONFIRMED_KEY_PREFIX}{}",
        session_id.trim().to_ascii_lowercase()
    )
}

/// Records an in-place reauthentication confirmation in `store` for
/// `REAUTHENTICATION_WINDOW_IN_MINUTES` (10 min), in the exact JSON format
/// shared with Node and `ou-domain-core` (`#13891`).
pub async fn record_reauthentication_confirmation(
    store: &dyn ChallengeStore,
    session_id: &str,
    user_id: &str,
    now_ms: i64,
) -> Result<(), AuthError> {
    let key = reauthentication_confirmed_key(session_id);
    let value = json!({
        "userId": user_id,
        "confirmedAt": now_ms,
    })
    .to_string();
    let ttl =
        Duration::from_secs(u64::try_from(REAUTHENTICATION_WINDOW_IN_MINUTES * 60).unwrap_or(600));
    store.set(&key, value, ttl).await
}

/// Checks whether `session_id` has an active in-place reauthentication
/// confirmation for `user_id` within `REAUTHENTICATION_WINDOW_IN_MINUTES`
/// in `store` (Valkey / `ChallengeStore`, #13891). Propagates cache errors so
/// callers fail closed when Valkey is unreachable.
pub async fn is_reauthentication_confirmed(
    store: &dyn ChallengeStore,
    session_id: &str,
    user_id: &str,
    now_ms: i64,
) -> Result<bool, AuthError> {
    let key = reauthentication_confirmed_key(session_id);
    let Some(raw) = store.get(&key).await? else {
        return Ok(false);
    };
    let Ok(kept) = serde_json::from_str::<Value>(&raw) else {
        return Ok(false);
    };
    let Some(confirmed_at) = kept["confirmedAt"].as_f64() else {
        return Ok(false);
    };
    if !confirmed_at.is_finite() {
        return Ok(false);
    }
    let matches_user = kept["userId"]
        .as_str()
        .is_some_and(|kept_user| kept_user.eq_ignore_ascii_case(user_id));
    if !matches_user {
        return Ok(false);
    }
    let window_ms = REAUTHENTICATION_WINDOW_IN_MINUTES * 60 * 1000;
    Ok((confirmed_at as i64).saturating_add(window_ms) > now_ms)
}

/// `REAUTHENTICATION_MESSAGES.passkeyNotAccepted`.
pub const PASSKEY_NOT_ACCEPTED_MESSAGE: &str =
    "Your passkey was not accepted. Try it again, or confirm it's you another way.";

/// `REAUTHENTICATION_MESSAGES.securityKeyNotAccepted`.
pub const SECURITY_KEY_NOT_ACCEPTED_MESSAGE: &str =
    "Your security key was not accepted. Try it again, or confirm it's you another way.";

/// `REAUTHENTICATION_MESSAGES.noPasskey`.
pub const NO_PASSKEY_MESSAGE: &str =
    "Your account has no passkey, so confirm it's you with your password.";

/// `REAUTHENTICATION_MESSAGES.noSecurityKey`.
pub const NO_SECURITY_KEY_MESSAGE: &str =
    "Your account has no security key, so enter a code from your authenticator app or a backup code.";

/// `Reauthentication.getWebAuthnOptions`' refusal of a `kind` that is neither.
pub const KIND_REQUIRED_MESSAGE: &str = "Say which key to use: SecurityKey or Passkey (kind).";

/// How long the browser is given to answer: `generateAuthenticationOptions`'
/// default, which Node's re-authentication options keep.
pub const REAUTHENTICATION_WEBAUTHN_TIMEOUT_MS: u64 = 60_000;

/// Which key a session confirms it's its person's with: Node's
/// `ReauthenticationWebAuthnKind`, read from the options request's `kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum ReauthenticationWebAuthnKind {
    /// The second step after the password: any of the account's keys,
    /// passkeys included, asked as sign-in's second step asks them
    /// (`userVerification: "preferred"`).
    SecurityKey,
    /// A passkey on its own, which must check its person
    /// (`userVerification: "required"`). A key registered as a second step
    /// only (`is_passkey: false`) is neither offered nor accepted.
    Passkey,
}

impl ReauthenticationWebAuthnKind {
    /// The kind a request names, as Node compares it: exactly
    /// `"SecurityKey"` or `"Passkey"`, or none.
    pub fn from_wire(value: &Value) -> Option<Self> {
        Self::deserialize(value).ok()
    }

    /// The name Node writes the kind with.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SecurityKey => "SecurityKey",
            Self::Passkey => "Passkey",
        }
    }

    /// The `userVerification` this kind's options ask for, and its answer must meet.
    pub const fn policy(self) -> UserVerificationPolicy {
        match self {
            Self::SecurityKey => UserVerificationPolicy::Preferred,
            Self::Passkey => UserVerificationPolicy::Required,
        }
    }

    /// The refusal of an answer that does not confirm.
    pub const fn not_accepted_message(self) -> &'static str {
        match self {
            Self::SecurityKey => SECURITY_KEY_NOT_ACCEPTED_MESSAGE,
            Self::Passkey => PASSKEY_NOT_ACCEPTED_MESSAGE,
        }
    }

    /// The refusal of options for an account with no key of this kind.
    pub const fn none_offered_message(self) -> &'static str {
        match self {
            Self::SecurityKey => NO_SECURITY_KEY_MESSAGE,
            Self::Passkey => NO_PASSKEY_MESSAGE,
        }
    }

    /// Whether `credential`, one of `user_id`'s, may answer for this kind.
    fn offers(self, credential: &StoredWebAuthnCredential, user_id: &str) -> bool {
        credential.user_id == user_id && (self == Self::SecurityKey || credential.is_passkey)
    }
}

/// The options for the prompt a session confirms it's its person's with,
/// offering those of `credentials` (the account's verified keys) that `kind`
/// accepts, with a challenge kept for `session_id` alone for five minutes.
///
/// `BadData` with `kind`'s [`none_offered_message`](ReauthenticationWebAuthnKind::none_offered_message)
/// when the account has no such key; a challenge store that cannot keep the
/// challenge is its own error.
pub async fn generate_webauthn_options(
    store: &dyn ChallengeStore,
    rp: &RelyingPartyConfig,
    session_id: &str,
    user_id: &str,
    kind: ReauthenticationWebAuthnKind,
    credentials: &[StoredWebAuthnCredential],
) -> Result<Value, AuthError> {
    let offered: Vec<Value> = credentials
        .iter()
        .filter(|credential| kind.offers(credential, user_id))
        .map(|credential| {
            let mut offer = json!({ "id": credential.credential_id, "type": "public-key" });
            if !credential.transports.is_empty() {
                offer["transports"] = json!(credential.transports);
            }
            offer
        })
        .collect();
    if offered.is_empty() {
        return Err(AuthError::BadData(kind.none_offered_message().to_string()));
    }
    let challenge = generate_webauthn_challenge();
    let kept = json!({ "challenge": challenge, "kind": kind.as_str(), "userId": user_id });
    let key = challenge_keys::reauthentication(session_id);
    store
        .set(&key, kept.to_string(), WEBAUTHN_CHALLENGE_TTL)
        .await?;
    Ok(json!({
        "rpId": rp.rp_id,
        "challenge": challenge,
        "allowCredentials": offered,
        "timeout": REAUTHENTICATION_WEBAUTHN_TIMEOUT_MS,
        "userVerification": kind.policy().as_str(),
    }))
}

/// Whether `answer`, the browser's `AuthenticationResponseJSON` as posted in
/// `passkeyCredential` or `securityKeyCredential`, confirms the session.
///
/// The session's challenge is spent first, whether or not the answer then
/// verifies, so no answer can be tried twice. It must have been issued to
/// `user_id` for `kind`. The answer must name one of `credentials` (the
/// account's verified keys) that `kind` accepts, be shaped as the browser
/// sends it, and pass [`verify_authentication_assertion`]: a `webauthn.get`
/// of that challenge at `rp.origin`, authenticator data led by the SHA-256 of
/// `rp.rp_id`, user presence, user verification when `kind` requires it, a
/// sign count past the stored one, and the stored key's signature.
///
/// Returns that credential with its new `counter`, which the caller stores.
/// Every refusal is `BadData` with `kind`'s
/// [`not_accepted_message`](ReauthenticationWebAuthnKind::not_accepted_message);
/// a challenge store that cannot answer is its own error.
pub async fn verify_webauthn_assertion(
    store: &dyn ChallengeStore,
    rp: &RelyingPartyConfig,
    session_id: &str,
    user_id: &str,
    kind: ReauthenticationWebAuthnKind,
    credentials: &[StoredWebAuthnCredential],
    answer: &Value,
) -> Result<StoredWebAuthnCredential, AuthError> {
    let not_accepted = || AuthError::BadData(kind.not_accepted_message().to_string());
    let key = challenge_keys::reauthentication(session_id);
    let kept = store.take(&key).await?;
    let challenge = kept
        .and_then(|kept| issued_challenge(&kept, user_id, kind))
        .ok_or_else(not_accepted)?;
    let assertion =
        AuthenticationAssertionPayload::from_browser_json(answer).ok_or_else(not_accepted)?;
    let credential = credentials
        .iter()
        .find(|credential| {
            credential.credential_id == assertion.id && kind.offers(credential, user_id)
        })
        .ok_or_else(not_accepted)?;
    let counter = verify_authentication_assertion(
        rp,
        &challenge,
        kind.policy(),
        credential,
        &assertion,
        false,
    )
    .map_err(|_| not_accepted())?;
    Ok(StoredWebAuthnCredential {
        counter,
        ..credential.clone()
    })
}

/// The challenge in `kept`, as [`generate_webauthn_options`] keeps it, if it
/// was issued to `user_id` for `kind`.
fn issued_challenge(
    kept: &str,
    user_id: &str,
    kind: ReauthenticationWebAuthnKind,
) -> Option<String> {
    let kept: Value = serde_json::from_str(kept).ok()?;
    if kept["userId"].as_str() != Some(user_id) || kept["kind"].as_str() != Some(kind.as_str()) {
        return None;
    }
    kept["challenge"]
        .as_str()
        .filter(|challenge| !challenge.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::passkeys::{FailingChallengeStore, InMemoryChallengeStore};

    #[tokio::test]
    async fn reauthentication_confirmation_checks_window_user_and_fails_closed(
    ) -> Result<(), AuthError> {
        let store = InMemoryChallengeStore::new();
        let now = 1_730_000_000_000_i64;
        assert!(!is_reauthentication_confirmed(&store, "sess-1", "user-1", now).await?);
        record_reauthentication_confirmation(&store, "SESS-1", "user-1", now).await?;
        assert!(is_reauthentication_confirmed(&store, "sess-1", "user-1", now + 60_000).await?);
        // Wrong user is refused.
        assert!(!is_reauthentication_confirmed(&store, "sess-1", "user-2", now + 60_000).await?);
        // Past 10-minute window is refused.
        assert!(
            !is_reauthentication_confirmed(&store, "sess-1", "user-1", now + 10 * 60 * 1000)
                .await?
        );
        // Unreachable store fails closed.
        assert!(
            is_reauthentication_confirmed(&FailingChallengeStore, "sess-1", "user-1", now)
                .await
                .is_err()
        );
        Ok(())
    }
}
