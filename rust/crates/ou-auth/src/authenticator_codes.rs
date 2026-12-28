//! A code of an authenticator app works once, on every server of the
//! installation (RFC 6238, section 5.2): at a sign-in, at "Confirm it's you"
//! and where an app is set up.

use crate::crypto_tokens::{totp_code_step, TOTP_VALIDATION_WINDOW};
use crate::passkeys::{challenge_keys, ChallengeStore};
use crate::AuthError;
use std::time::Duration;

/// What entering a code again is refused with
/// (`REAUTHENTICATION_MESSAGES.usedCode`).
pub const USED_CODE_MESSAGE: &str = "That code was used already. Wait for your authenticator app to show the next one, then enter it.";

/// How long a used code is kept: for all the steps in which it would be taken.
const USED_CODE_TTL: Duration =
    Duration::from_secs((2 * TOTP_VALIDATION_WINDOW.unsigned_abs() + 1) * 30);

/// What a code somebody entered is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnteredCode {
    /// The app shows it around now, and nobody has entered it before.
    Right,
    /// The app does not show it around now.
    Wrong,
    /// It was right once, and has been entered then.
    Used,
}

/// What `code` is to the authenticator app `app_id`, which shows the codes of
/// `secret`. A right one is used up by this, on every server that shares
/// `used`; while used codes cannot be kept there, none is right.
pub async fn use_authenticator_code(
    used: &dyn ChallengeStore,
    app_id: &str,
    secret: &str,
    code: &str,
    now_unix_seconds: u64,
) -> Result<EnteredCode, AuthError> {
    let Some(step) = totp_code_step(secret, code, now_unix_seconds) else {
        return Ok(EnteredCode::Wrong);
    };
    let key = challenge_keys::used_authenticator_code(app_id, step);
    let marked = used.set_nx(&key, "used".to_string(), USED_CODE_TTL).await;
    let is_first = marked.inspect_err(|error| {
        tracing::error!(%error, "An authenticator code could not be marked as used, so it was not taken.");
    })?;
    Ok(if is_first {
        EnteredCode::Right
    } else {
        EnteredCode::Used
    })
}

#[cfg(test)]
mod tests {
    use super::{use_authenticator_code, EnteredCode};
    use crate::crypto_tokens::generate_totp_code;
    use crate::passkeys::InMemoryChallengeStore;
    use crate::AuthError;

    #[tokio::test]
    async fn each_code_of_each_app_is_right_once() -> Result<(), AuthError> {
        const SECRET: &str = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";
        const NOW: u64 = 1_700_000_000;
        let used = InMemoryChallengeStore::new();
        let code = generate_totp_code(SECRET, NOW)?;
        let next = generate_totp_code(SECRET, NOW + 30)?;
        for (app, code, at, expected) in [
            ("phone", &code, NOW, EnteredCode::Right),
            ("phone", &code, NOW, EnteredCode::Used),
            // Used for as long as it would be taken.
            ("phone", &code, NOW + 90, EnteredCode::Used),
            ("phone", &code, NOW + 120, EnteredCode::Wrong),
            ("phone", &next, NOW, EnteredCode::Right),
            // The same code of another app is another code.
            ("tablet", &code, NOW, EnteredCode::Right),
            ("tablet", &"000000".to_string(), NOW, EnteredCode::Wrong),
        ] {
            let entered = use_authenticator_code(&used, app, SECRET, code, at).await?;
            assert_eq!(entered, expected, "{app}: {code} at {at}");
        }
        Ok(())
    }
}
