//! That a probe was refused for a wrong key is shown on its page, for a day: when, from which
//! address, which release the probe said it runs, and whether its key is the one from before a
//! reset.

use super::*;
use crate::wire::sha256_hex;
use ou_domain_core::probe_valkey::{read_string, PROBE_REFUSAL_PREFIX};
use ou_model_hooks::resource_defaults::probe_key_reset_cache_key;
use ou_monitor::probe_store::canonical_version;
use std::collections::HashSet;

const SHOWN_FOR: Duration = Duration::from_secs(24 * 60 * 60);
/// In each such time a server notes a probe's refusal once, and those of so many probes: a
/// client that keeps sending wrong keys causes no more work than that.
const NOTED_ONCE_IN: Duration = Duration::from_secs(10);
const MOST_NOTED_AT_ONCE: usize = 50;
const MAX_ADDRESS_LENGTH: usize = 64;

/// The probes whose refusals this server noted lately.
#[derive(Default)]
pub(super) struct KeyRefusals {
    lately: Mutex<(Option<Instant>, HashSet<String>)>,
}

impl KeyRefusals {
    /// Whether a refusal of `probe_id` is to be noted at `now`.
    fn take_turn(&self, probe_id: &str, now: Instant) -> bool {
        let mut lately = self.lately.lock();
        let (since, probes) = &mut *lately;
        if since.is_none_or(|since| now.saturating_duration_since(since) >= NOTED_ONCE_IN) {
            *since = Some(now);
            probes.clear();
        }
        probes.len() < MOST_NOTED_AT_ONCE && probes.insert(probe_id.to_string())
    }
}

/// What the server remembers of a probe's key when a person resets it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeyReset {
    previous_key_hash: String,
    reset_at: String,
}

impl ProbeIngestState {
    /// Notes that `probe_id` (in small letters) was refused with `key`, if a probe has this id.
    /// The request is answered meanwhile. `version` says which release the probe said it runs.
    pub(super) fn note_refused_key(
        &self,
        probe_id: String,
        key: String,
        address: Option<String>,
        version: impl FnOnce() -> Option<String>,
    ) {
        let Some(cache) = self.heartbeat_stores.cache.clone() else {
            return;
        };
        if !self.key_refusals.take_turn(&probe_id, Instant::now()) {
            return;
        }
        // Anybody can send a wrong key: no other words of theirs come onto the page.
        let version = version().and_then(|version| canonical_version(&version));
        let address = address.map(|text| text.chars().take(MAX_ADDRESS_LENGTH).collect::<String>());
        let refused_at = Utc::now();
        let state = self.clone();
        ou_runtime::requests::spawn(async move {
            if !state.has_probe_with_id(&probe_id).await {
                return;
            }
            let reset = read_string(Some(&cache), &probe_key_reset_cache_key(&probe_id)).await;
            let sent = sha256_hex(key.as_bytes());
            let reset = reset
                .and_then(|reset| serde_json::from_str::<KeyReset>(&reset).ok())
                .filter(|reset| ct_eq_bytes(reset.previous_key_hash.as_bytes(), sent.as_bytes()));
            let refusal = json!({
                "refusedAt": refused_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                "reason": if reset.is_some() { "keyReset" } else { "wrongKey" },
                "clientAddress": address,
                "sentVersion": version,
                "keyResetAt": reset.map(|reset| reset.reset_at),
            });
            let place = format!("{PROBE_REFUSAL_PREFIX}{probe_id}");
            if let Err(error) = cache.set(&place, refusal.to_string(), SHOWN_FOR).await {
                tracing::debug!(%error, "A probe's page does not show that its key was refused.");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_probes_refusal_is_noted_once_in_ten_seconds_and_those_of_fifty_probes(
    ) -> Result<(), &'static str> {
        let refusals = KeyRefusals::default();
        let start = Instant::now();
        let later = |seconds| {
            start
                .checked_add(Duration::from_secs(seconds))
                .ok_or("no such time")
        };
        assert!(refusals.take_turn("p-0", start));
        assert!(!refusals.take_turn("p-0", later(9)?));
        let noted = (1..100).filter(|n| refusals.take_turn(&format!("p-{n}"), start));
        assert_eq!(noted.count(), 49);
        assert!(refusals.take_turn("p-0", later(10)?));
        assert!(refusals.take_turn("p-99", later(11)?));
        Ok(())
    }
}
