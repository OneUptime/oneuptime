//! The keys a person is recorded under (Node's `SessionReplayIdentity`): the
//! one-way `identifiedUserKey` session replay stores in place of the
//! reference the host page identified them by, an HMAC-SHA256 of the
//! reference keyed by `ENCRYPTION_SECRET` and the project - the key the
//! ingest stamps (`ou_ingest::session_replay::derive_identified_user_key`).
//! While a rotation of the secret is under way, the person's older sessions
//! carry the key the previous secret made, so an erasure matches both.

use hmac::{Hmac, Mac};
use ou_config::EnvSource;
use sha2::Sha256;

/// The secret Node read when `ENCRYPTION_SECRET` is unset (`|| "secret"`).
pub const DEFAULT_ENCRYPTION_SECRET: &str = "secret";

/// The key `user_ref` makes in the project under `secret` (`buildUserKeyWith`).
pub fn build_user_key_with(secret: &str, project_id: &str, user_ref: &str) -> String {
    let key = format!("{secret}:{project_id}");
    Hmac::<Sha256>::new_from_slice(key.as_bytes())
        .map(|mut mac| {
            mac.update(user_ref.trim().as_bytes());
            hex::encode(mac.finalize().into_bytes())
        })
        .unwrap_or_default()
}

/// Every key `user_ref` makes in the project: under `ENCRYPTION_SECRET`,
/// and under `ENCRYPTION_SECRET_PREVIOUS` while a rotation is under way
/// (`buildUserKeys`).
pub fn build_user_keys(env: &EnvSource, project_id: &str, user_ref: &str) -> Vec<String> {
    let secret = env
        .encryption_secret()
        .unwrap_or_else(|| DEFAULT_ENCRYPTION_SECRET.to_string());
    let mut keys = vec![build_user_key_with(&secret, project_id, user_ref)];
    if let Some(previous) = env
        .previous_encryption_secret()
        .filter(|previous| *previous != secret)
    {
        keys.push(build_user_key_with(&previous, project_id, user_ref));
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_makes_the_key_the_ingest_stamps() {
        // HMAC-SHA256("secret:p1", "alice@example.com").
        let key = build_user_key_with("secret", "p1", "  alice@example.com ");
        assert_eq!(key.len(), 64);
        assert_eq!(
            key,
            build_user_key_with("secret", "p1", "alice@example.com")
        );
        assert_ne!(
            key,
            build_user_key_with("secret", "p2", "alice@example.com")
        );
    }

    #[test]
    fn a_rotation_under_way_adds_the_previous_secrets_key() {
        let env = EnvSource::from_pairs([
            ("ENCRYPTION_SECRET", "new"),
            ("ENCRYPTION_SECRET_PREVIOUS", "old"),
        ]);
        assert_eq!(
            build_user_keys(&env, "p1", "bob"),
            [
                build_user_key_with("new", "p1", "bob"),
                build_user_key_with("old", "p1", "bob")
            ]
        );
        let same = EnvSource::from_pairs([
            ("ENCRYPTION_SECRET", "new"),
            ("ENCRYPTION_SECRET_PREVIOUS", "new"),
        ]);
        assert_eq!(build_user_keys(&same, "p1", "bob").len(), 1);
        assert_eq!(
            build_user_keys(&EnvSource::default(), "p1", "bob"),
            [build_user_key_with("secret", "p1", "bob")]
        );
    }
}
