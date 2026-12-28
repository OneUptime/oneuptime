//! The keys of a Cloud AI agent: one cloud account's, and nothing else (Node's
//! `CloudAiAgentKey.ts`).
//!
//! `CloudAccount.aiAgentKeys` keeps the SHA-256 of each, never the key. A key made for the
//! account's setup command is pending until an agent connects with it, for a day at most, and
//! the agent's key so far works beside it. The first registration that is let in with a pending
//! key makes it the agent's, and the key before stops working. From then on, and after "Reset
//! agent", the project's telemetry ingestion key connects no agent of the account.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_crypto::timing_safe_equal;
use serde_json::{json, Value};

/// How many keys that never connected an account keeps, the newest first.
pub const MAX_PENDING_KEYS: usize = 5;
/// For how many hours such a key works.
pub const PENDING_KEY_HOURS: i64 = 24;
/// How far ahead the clock of the server that made a key may be.
const CLOCK_SKEW_SECONDS: i64 = 60;

/// The keys of an account's agent, as `CloudAccount.aiAgentKeys` keeps them.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountAgentKeys {
    /// The one the agent connects with.
    current: Option<Value>,
    /// Those no agent has connected with yet, the newest first.
    pending: Vec<Value>,
    is_own_key_required: bool,
    /// When "Reset agent" revoked the keys, while none has connected since.
    revoked_at: Option<Value>,
}

/// What a registration that is let in does to the account's keys.
#[derive(Debug, Clone, PartialEq)]
pub enum Connected {
    /// Nothing: it came with the agent's key.
    WithTheSameKey,
    /// It came with a pending key, which is the agent's from now on.
    WithANewKey {
        /// The keys to keep.
        keys: AccountAgentKeys,
        /// Who made it, when that is known.
        made_by_user_id: Option<String>,
    },
}

impl AccountAgentKeys {
    /// The keys `stored` holds, or none when the account never had one: its agent connects with
    /// the project's ingestion key, as every agent set up before these keys does. What cannot be
    /// read is no key, and still keeps the ingestion key out.
    pub fn read(stored: Option<&Value>) -> Option<Self> {
        let stored = stored.filter(|value| !value.is_null())?;
        let field = |name: &str| stored.get(name).filter(|value| !value.is_null());
        let pending = field("pending").and_then(Value::as_array);
        Some(Self {
            current: field("current")
                .filter(|key| hash_of(key).is_some())
                .cloned(),
            pending: pending
                .into_iter()
                .flatten()
                .filter(|key| hash_of(key).is_some())
                .take(MAX_PENDING_KEYS)
                .cloned()
                .collect(),
            is_own_key_required: stored.get("isOwnKeyRequired") != Some(&Value::Bool(false))
                || field("current").is_some()
                || field("revokedAt").is_some(),
            revoked_at: field("revokedAt").cloned(),
        })
    }

    /// The keys after "Reset agent": none works any more, and only a new one connects an agent.
    pub fn revoked(now: DateTime<Utc>) -> Self {
        Self {
            current: None,
            pending: Vec::new(),
            is_own_key_required: true,
            revoked_at: Some(json!(iso(now))),
        }
    }

    /// `keys` with a new one, pending until an agent connects with it. The agent's own key stays,
    /// and those that no longer work go.
    pub fn with_new(
        keys: Option<Self>,
        hash: &str,
        made_by_user_id: Option<&str>,
        now: DateTime<Utc>,
    ) -> Self {
        let mut keys = keys.unwrap_or(Self {
            current: None,
            pending: Vec::new(),
            is_own_key_required: false,
            revoked_at: None,
        });
        keys.pending
            .retain(|key| is_still_pending(key, now) && hash_of(key) != Some(hash));
        let mut made = json!({ "hash": hash, "madeAt": iso(now) });
        if let Some(user) = made_by_user_id.map(str::trim).filter(|id| !id.is_empty()) {
            made["madeByUserId"] = json!(user.to_ascii_lowercase());
        }
        keys.pending.insert(0, made);
        keys.pending.truncate(MAX_PENDING_KEYS);
        keys
    }

    /// Whether the account's agent has a key of its own.
    pub fn has_agent_key(&self) -> bool {
        self.current.is_some()
    }

    /// Whether the project's ingestion key no longer connects an agent of the account.
    pub fn is_own_key_required(&self) -> bool {
        self.is_own_key_required
    }

    /// What it does that an agent is let in with the key of this SHA-256, or none when that key
    /// does not work (any more).
    pub fn connect(&self, hash: &str, now: DateTime<Utc>) -> Option<Connected> {
        let is_it = |key: &&Value| hash_of(key).is_some_and(|kept| timing_safe_equal(hash, kept));
        if self.current.as_ref().filter(is_it).is_some() {
            return Some(Connected::WithTheSameKey);
        }
        let working = || self.pending.iter().filter(|key| is_still_pending(key, now));
        let mut current = working().find(is_it)?.clone();
        current["firstUsedAt"] = json!(iso(now));
        let made_by = current.get("madeByUserId").and_then(Value::as_str);
        Some(Connected::WithANewKey {
            made_by_user_id: made_by.map(str::to_string),
            keys: Self {
                current: Some(current),
                // Another admin's command may be on its way.
                pending: working().filter(|key| !is_it(key)).cloned().collect(),
                is_own_key_required: true,
                revoked_at: None,
            },
        })
    }

    /// The keys as the account keeps them.
    pub fn to_stored(&self) -> Value {
        let mut stored = json!({
            "current": self.current,
            "pending": self.pending,
            "isOwnKeyRequired": self.is_own_key_required,
        });
        if let Some(revoked_at) = &self.revoked_at {
            stored["revokedAt"] = revoked_at.clone();
        }
        stored
    }
}

fn hash_of(key: &Value) -> Option<&str> {
    key.get("hash")?.as_str().filter(|hash| !hash.is_empty())
}

/// Whether a key that never connected still works: for a day after it was made.
fn is_still_pending(key: &Value, now: DateTime<Utc>) -> bool {
    let made_at = key.get("madeAt").and_then(Value::as_str);
    made_at
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .is_some_and(|at| {
            let age = now.signed_duration_since(at);
            age >= -Duration::seconds(CLOCK_SKEW_SECONDS)
                && age < Duration::hours(PENDING_KEY_HOURS)
        })
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn at(hours: i64) -> DateTime<Utc> {
        DateTime::<Utc>::UNIX_EPOCH + Duration::hours(500_000 + hours)
    }

    fn hashes(keys: &AccountAgentKeys) -> (Option<&str>, Vec<&str>) {
        (
            keys.current.as_ref().and_then(hash_of),
            keys.pending.iter().filter_map(hash_of).collect(),
        )
    }

    #[test]
    fn a_new_key_waits_beside_the_agents_and_replaces_it_once_an_agent_connects_with_it(
    ) -> TestResult {
        assert_eq!(AccountAgentKeys::read(None), None);
        assert_eq!(AccountAgentKeys::read(Some(&Value::Null)), None);

        let keys = AccountAgentKeys::with_new(None, "first", Some(" 5B1F "), at(0));
        assert_eq!(keys.pending[0]["madeByUserId"], "5b1f");
        assert!(!keys.is_own_key_required(), "no agent connected with it");
        assert!(!keys.has_agent_key());
        let Some(Connected::WithANewKey {
            keys,
            made_by_user_id,
        }) = keys.connect("first", at(1))
        else {
            return Err("the first key does not connect".into());
        };
        assert_eq!(made_by_user_id.as_deref(), Some("5b1f"));
        assert!(keys.is_own_key_required() && keys.has_agent_key());
        assert_eq!(
            keys.connect("first", at(900)),
            Some(Connected::WithTheSameKey)
        );

        // Two admins open the dialog, and one of the two commands runs.
        let keys = AccountAgentKeys::with_new(Some(keys), "second", None, at(1));
        let keys = AccountAgentKeys::with_new(Some(keys), "third", None, at(2));
        assert_eq!(hashes(&keys), (Some("first"), vec!["third", "second"]));
        let Some(Connected::WithANewKey {
            keys,
            made_by_user_id: None,
        }) = keys.connect("second", at(3))
        else {
            return Err("the second key does not connect".into());
        };
        assert_eq!(hashes(&keys), (Some("second"), vec!["third"]));
        assert_eq!(keys.connect("first", at(3)), None);
        let current = keys.current.as_ref().ok_or("no key")?;
        assert_eq!(current["firstUsedAt"], iso(at(3)));

        // As the account keeps them, they are the same keys.
        assert_eq!(AccountAgentKeys::read(Some(&keys.to_stored())), Some(keys));
        Ok(())
    }

    #[test]
    fn a_key_that_never_connected_works_for_a_day() {
        let keys = AccountAgentKeys::with_new(None, "first", None, at(0));
        for (hours, connects) in [(-1, false), (0, true), (23, true), (24, false)] {
            assert_eq!(
                keys.connect("first", at(hours)).is_some(),
                connects,
                "{hours}"
            );
        }
        // It makes room for the next one.
        let keys = AccountAgentKeys::with_new(Some(keys), "second", None, at(24));
        assert_eq!(hashes(&keys), (None, vec!["second"]));
        // One that does not say when it was made never works.
        let undated = json!({ "pending": [{ "hash": "first" }], "isOwnKeyRequired": false });
        let undated = AccountAgentKeys::read(Some(&undated));
        assert!(undated.is_some_and(|keys| keys.connect("first", at(0)).is_none()));
    }

    #[test]
    fn a_reset_ends_every_key_and_keeps_the_ingestion_key_out() -> TestResult {
        let revoked = AccountAgentKeys::revoked(at(5));
        assert!(revoked.is_own_key_required());
        assert_eq!(hashes(&revoked), (None, vec![]));
        // Also once a new key was made that no agent has connected with yet.
        let keys = AccountAgentKeys::with_new(Some(revoked), "new", None, at(6));
        assert!(keys.is_own_key_required());
        assert_eq!(keys.to_stored()["revokedAt"], iso(at(5)));
        let Some(Connected::WithANewKey { keys, .. }) = keys.connect("new", at(7)) else {
            return Err("the new key does not connect".into());
        };
        assert_eq!(keys.to_stored().get("revokedAt"), None);
        Ok(())
    }

    #[test]
    fn what_cannot_be_read_is_no_key_and_keeps_the_ingestion_key_out() {
        for stored in [
            json!("keys"),
            json!([]),
            json!({}),
            json!({ "current": 7, "isOwnKeyRequired": false }),
            json!({ "current": null, "pending": "first", "isOwnKeyRequired": "no" }),
            json!({ "revokedAt": "yesterday", "isOwnKeyRequired": false }),
        ] {
            let keys = AccountAgentKeys::read(Some(&stored));
            assert!(
                keys.is_some_and(
                    |keys| keys.is_own_key_required() && keys.connect("first", at(0)).is_none()
                ),
                "{stored}"
            );
        }
    }
}
