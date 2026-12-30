//! The server's first account, which becomes its admin: only the person who
//! installed the server may create it, with the server's setup token, and
//! through the sign-up everyone else uses (`FirstAdminSetupToken`, #12837).

use crate::crypto_tokens::TokenSigningKey;
use crate::AuthError;
use ou_config::setup::is_shipped_secret_value;
use serde_json::Value;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// The longest setup token taken, in UTF-16 units (`SETUP_TOKEN_MAX_LENGTH`).
pub const SETUP_TOKEN_MAX_LENGTH: usize = 512;

/// Where a sign-up carries the setup token: `miscDataProps.setupToken`
/// (`SETUP_TOKEN_MISC_DATA_KEY`).
pub const SETUP_TOKEN_MISC_DATA_KEY: &str = "setupToken";

/// What the derived token is derived for (`DERIVED_SETUP_TOKEN_LABEL`).
const DERIVED_SETUP_TOKEN_LABEL: &str = "oneuptime-first-admin-setup-token";

/// How many bytes of the derivation the derived token is, in hex
/// (`DERIVED_SETUP_TOKEN_BYTES`).
const DERIVED_SETUP_TOKEN_BYTES: usize = 16;

/// Waits for, and holds until its transaction ends, the lock the server's
/// first account is made under (`runFirstMasterAdminElection`): whether the
/// server has an account is asked again once it is held, in the transaction
/// that then makes one, so it is made once whoever makes it - a sign-up, or
/// the migrate job from the server's own settings.
pub const FIRST_ACCOUNT_LOCK_SQL: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('UserService.firstMasterAdminElection', 0))";

/// What a first account's sign-up is told when another made one meanwhile.
pub const FIRST_ACCOUNT_MADE_MESSAGE: &str =
    "This server's first account was just created, so no other was. Sign up again to create yours.";

/// The first account's sign-up without the setup token
/// (`FIRST_ADMIN_SETUP_MESSAGES.setupTokenMissing`).
pub const SETUP_TOKEN_MISSING_MESSAGE: &str = "This OneUptime server has no accounts yet, and only the person who installed it can create the first one, which becomes its admin. Open the sign-up link the install printed: it holds the server's setup token.";

/// The first account's sign-up with another token
/// (`FIRST_ADMIN_SETUP_MESSAGES.setupTokenWrong`).
pub const SETUP_TOKEN_WRONG_MESSAGE: &str = "This sign-up link does not hold this server's setup token, so no account was created. Open the link the install printed, or print it again on the server: npm run status-check on Docker Compose, helm status on Kubernetes.";

/// The setup token the server was given, `configured` (the `ONEUPTIME_SETUP_TOKEN` setting)
/// without the whitespace around it (`FirstAdminSetupToken.getConfiguredToken`): none when it is
/// unset, blank, a value the repository ships, or longer than any sign-up could send.
pub fn configured_setup_token(configured: Option<&str>) -> Option<&str> {
    configured
        .filter(|value| !is_shipped_secret_value(Some(value)))
        .map(str::trim)
        .filter(|token| fits(token))
}
/// The setup token the server takes (`FirstAdminSetupToken.getToken`): the
/// [`configured_setup_token`], or else the first
/// [`DERIVED_SETUP_TOKEN_BYTES`] bytes of the token signing key's
/// derivation for the setup token, in hex.
pub fn setup_token(configured: Option<&str>, key: &TokenSigningKey) -> String {
    match configured_setup_token(configured) {
        Some(token) => token.to_string(),
        None => {
            hex::encode(&key.derive_key(DERIVED_SETUP_TOKEN_LABEL)[..DERIVED_SETUP_TOKEN_BYTES])
        }
    }
}

/// The setup token a sign-up's `miscDataProps` carries (`readSetupToken`):
/// text, trimmed, neither blank nor longer than [`SETUP_TOKEN_MAX_LENGTH`].
pub fn read_setup_token(misc_data_props: &Value) -> Option<&str> {
    misc_data_props[SETUP_TOKEN_MISC_DATA_KEY]
        .as_str()
        .map(str::trim)
        .filter(|token| !token.is_empty() && fits(token))
}

/// Whether `candidate` is the server's setup token `expected`
/// (`FirstAdminSetupToken.matches`): their SHA-256 digests compared in
/// constant time, so the comparison says nothing of how much matched.
pub fn setup_token_matches(expected: &str, candidate: &str) -> bool {
    let given = candidate.trim();
    if given.is_empty() || !fits(given) {
        return false;
    }
    let (given, expected) = (Sha256::digest(given), Sha256::digest(expected));
    bool::from(given.ct_eq(&expected))
}

/// Refuses the first account's sign-up unless it holds the server's setup
/// token `expected` (`FirstAdminSetupToken.assertMatches`).
pub fn assert_setup_token(expected: &str, candidate: Option<&str>) -> Result<(), AuthError> {
    match candidate {
        None => Err(AuthError::BadData(SETUP_TOKEN_MISSING_MESSAGE.to_string())),
        Some(candidate) if !setup_token_matches(expected, candidate) => {
            Err(AuthError::BadData(SETUP_TOKEN_WRONG_MESSAGE.to_string()))
        }
        Some(_) => Ok(()),
    }
}

/// Whether `token` is no longer than [`SETUP_TOKEN_MAX_LENGTH`], counted as
/// JavaScript counts a string's length.
fn fits(token: &str) -> bool {
    token.encode_utf16().count() <= SETUP_TOKEN_MAX_LENGTH
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The secret Node's `FirstAdminSetupToken.getToken` derived the token
    /// below from, made at run time.
    fn signing_key() -> TokenSigningKey {
        let secret = ["probe", "signing", "secret", "for", "setup", "tests"].join("-");
        TokenSigningKey::from_encryption_secret(Some(&secret))
    }

    #[test]
    fn the_setup_token_is_nodes() {
        let key = signing_key();
        // What Node derived for this secret, with no token configured.
        let derived = concat!("c3e8aee2484e6a08", "e137138444ec274d");
        assert_eq!(setup_token(None, &key), derived);
        let configured = ["configured", "setup", "token"].join("-");
        let padded = format!("  {configured}  ");
        assert_eq!(setup_token(Some(&padded), &key), configured);
        // Too long, blank, or a shipped placeholder: the derived token.
        let too_long = "x".repeat(SETUP_TOKEN_MAX_LENGTH + 1);
        assert_eq!(setup_token(Some(&too_long), &key), derived);
        assert_eq!(setup_token(Some("   "), &key), derived);
    }

    #[test]
    fn a_sign_up_carries_the_token_as_node_reads_it() {
        let longest = "y".repeat(SETUP_TOKEN_MAX_LENGTH);
        let too_long = "y".repeat(SETUP_TOKEN_MAX_LENGTH + 1);
        let cases = [
            (json!({ "setupToken": "  abc  " }), Some("abc")),
            (json!({ "setupToken": "   " }), None),
            (json!({ "setupToken": 5 }), None),
            (json!({ "setupToken": too_long }), None),
            (json!({ "setupToken": longest }), Some(longest.as_str())),
            (json!({}), None),
            (Value::Null, None),
        ];
        for (misc, expected) in &cases {
            assert_eq!(read_setup_token(misc), *expected, "{misc}");
        }
    }

    #[test]
    fn only_the_servers_token_matches() {
        let token = setup_token(None, &signing_key());
        assert!(setup_token_matches(&token, &format!("  {token} ")));
        assert!(!setup_token_matches(&token, "c3e8aee2"));
        assert!(!setup_token_matches(&token, " "));
        assert!(!setup_token_matches(
            &token,
            &"z".repeat(SETUP_TOKEN_MAX_LENGTH + 1)
        ));
        let refusal = |candidate| match assert_setup_token(&token, candidate) {
            Err(AuthError::BadData(message)) => Some(message),
            _ => None,
        };
        assert_eq!(refusal(None).as_deref(), Some(SETUP_TOKEN_MISSING_MESSAGE));
        assert_eq!(
            refusal(Some("wrong")).as_deref(),
            Some(SETUP_TOKEN_WRONG_MESSAGE)
        );
        assert_eq!(refusal(Some(&token)), None);
    }
}
