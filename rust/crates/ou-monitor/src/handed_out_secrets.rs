//! Which values of secrets the probes were handed of late.
//!
//! A check is read for the values it was made with, to hide them in what it reports. When it
//! comes in, a secret may have another value, the monitor no access to it any more, and its step
//! another text. So the server that hands a monitor to a probe notes what it filled in, and the
//! one that takes the check in looks for that too, beside what the secrets are by then. The note
//! is in the cache that the servers share, encrypted as the secrets are in the database.

use crate::monitor_keys::KeySecrets;
use crate::probe_extras::PROBE_CACHE_OP_TIMEOUT;
use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, CacheError};
use serde_json::json;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use uuid::Uuid;

/// How the key of a note starts.
const NAMESPACE: &str = "monitor-secrets-handed-out";

const HOUR_MS: u64 = 60 * 60 * 1_000;
/// How long after a monitor was handed out a check of it can come in: a probe keeps a result that
/// it cannot send for a day at most.
const COMES_IN_WITHIN_MS: u64 = 25 * HOUR_MS;
/// A value that is handed out again and again is written down once in this time.
const WRITTEN_EVERY_MS: u64 = HOUR_MS;
/// How long a value is noted once it was written down.
pub(crate) const KEPT_FOR: Duration = Duration::from_millis(COMES_IN_WITHIN_MS + WRITTEN_EVERY_MS);
/// How many bytes the values in one note may have: those that were handed out last are kept.
const MOST_BYTES: usize = 256 * 1024;

/// A monitor or a monitor test that is handed out, and the values that were filled into it.
pub(crate) type FilledIn = (Uuid, BTreeSet<String>);

/// Each value, and until when a check can come in that was made with it.
type Note = BTreeMap<String, i64>;

/// Of a monitor, or a monitor test, the note for one probe: no two servers write it at once.
fn key_of(id: Uuid, probe_id: Uuid) -> String {
    format!("{NAMESPACE}-{id}-{probe_id}")
}

/// What a note still says at `now_ms`. One that cannot be read says nothing: it was encrypted
/// with a secret that the server does not have any more.
fn read_note(kept: Option<&str>, key_secrets: &KeySecrets, now_ms: i64) -> Note {
    let note = kept.and_then(|kept| key_secrets.reveal(kept));
    let note = note.and_then(|note| serde_json::from_str::<Note>(&note).ok());
    let mut note = note.unwrap_or_default();
    note.retain(|_, until| *until > now_ms);
    note
}

/// `note` once `values` were handed out at `now_ms`; `None` when it says so already.
fn with_values(mut note: Note, values: &BTreeSet<String>, now_ms: i64) -> Option<Note> {
    let comes_in_until = now_ms.saturating_add_unsigned(COMES_IN_WITHIN_MS);
    let is_noted = |value: &String| {
        note.get(value)
            .is_some_and(|until| *until >= comes_in_until)
    };
    if values.iter().all(is_noted) {
        return None;
    }
    let until = comes_in_until.saturating_add_unsigned(WRITTEN_EVERY_MS);
    note.extend(values.iter().map(|value| (value.clone(), until)));
    let mut latest: Vec<(String, i64)> = note.into_iter().collect();
    latest.sort_by_key(|(_, until)| Reverse(*until));
    let mut room = MOST_BYTES;
    latest.retain(|(value, _)| {
        let left = room.checked_sub(value.len());
        room = left.unwrap_or(room);
        left.is_some()
    });
    Some(latest.into_iter().collect())
}

/// Notes what the probe `probe_id` is handed, before it has it. A cache that does not take the
/// note holds nobody up: the checks are then read for what the secrets are as they come in.
pub(crate) async fn note_handed_out(
    cache: &dyn CacheBackend,
    key_secrets: &KeySecrets,
    probe_id: Uuid,
    filled_in: &[FilledIn],
    now: DateTime<Utc>,
) {
    let written = write_notes(cache, key_secrets, probe_id, filled_in, now);
    let why = match tokio::time::timeout(PROBE_CACHE_OP_TIMEOUT, written).await {
        Ok(Ok(())) => return,
        Ok(Err(error)) => error.to_string(),
        Err(_) => "the cache was too slow".to_string(),
    };
    tracing::warn!(%probe_id, %why, "it could not be noted which secrets a probe was handed");
}

async fn write_notes(
    cache: &dyn CacheBackend,
    key_secrets: &KeySecrets,
    probe_id: Uuid,
    filled_in: &[FilledIn],
    now: DateTime<Utc>,
) -> Result<(), CacheError> {
    let now_ms = now.timestamp_millis();
    let filled_in = filled_in.iter().filter(|(_, values)| !values.is_empty());
    let (keys, values): (Vec<String>, Vec<&BTreeSet<String>>) = filled_in
        .map(|(id, values)| (key_of(*id, probe_id), values))
        .unzip();
    if keys.is_empty() {
        return Ok(());
    }
    let kept = cache.get_many(&keys).await?;
    for ((key, values), kept) in keys.iter().zip(values).zip(kept) {
        let note = read_note(kept.as_deref(), key_secrets, now_ms);
        if let Some(note) = with_values(note, values, now_ms) {
            let note = key_secrets.conceal(&json!(note).to_string());
            cache.set(key, note, KEPT_FOR).await?;
        }
    }
    Ok(())
}

/// The values that a check of the monitor, or the monitor test, `id` can have been made with when
/// it comes in from the probe `probe_id` at `now`, as far as they are noted.
pub(crate) async fn handed_out_with(
    cache: &dyn CacheBackend,
    key_secrets: &KeySecrets,
    (id, probe_id): (Uuid, Uuid),
    now: DateTime<Utc>,
) -> Result<BTreeSet<String>, CacheError> {
    let kept = cache.get(&key_of(id, probe_id)).await?;
    let note = read_note(kept.as_deref(), key_secrets, now.timestamp_millis());
    Ok(note.into_keys().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;
    use ou_cache::testing::{each_server_cache, ValkeyAway};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn set_of<const N: usize>(values: [&str; N]) -> BTreeSet<String> {
        values.map(str::to_string).into()
    }

    /// A value is noted for as long as a check can come in that was made with it, whatever the
    /// secret is by then, and in the cache it is encrypted.
    #[tokio::test]
    async fn a_value_is_noted_for_as_long_as_a_check_made_with_it_can_come_in() -> TestResult {
        let key_secrets = KeySecrets::new("a-secret-of-the-server", None);
        let start = Utc::now();
        let at = |hours: i64| start + TimeDelta::hours(hours);
        for cache in each_server_cache().await? {
            let [monitor, other, probe] = [(); 3].map(|()| Uuid::new_v4());
            let noted = async |id: Uuid, now: DateTime<Utc>| {
                handed_out_with(&cache, &key_secrets, (id, probe), now).await
            };
            let first = [
                (monitor, set_of(["first-value", "a-value-that-stays"])),
                (other, BTreeSet::new()),
            ];
            note_handed_out(&cache, &key_secrets, probe, &first, start).await;
            let second = [(monitor, set_of(["second-value", "a-value-that-stays"]))];
            note_handed_out(&cache, &key_secrets, probe, &second, at(2)).await;

            let all = set_of(["first-value", "second-value", "a-value-that-stays"]);
            assert_eq!(noted(monitor, at(2)).await?, all);
            assert_eq!(noted(monitor, at(25)).await?, all);
            let of_late = set_of(["second-value", "a-value-that-stays"]);
            assert_eq!(noted(monitor, at(27)).await?, of_late);
            assert_eq!(noted(monitor, at(29)).await?, set_of([]));
            assert_eq!(noted(other, start).await?, set_of([]));

            let kept = cache.get(&key_of(monitor, probe)).await?.ok_or("no note")?;
            assert!(!kept.contains("value"), "{kept}");
            assert_eq!(cache.get(&key_of(other, probe)).await?, None);
            // Another probe was handed nothing.
            let to_another = (monitor, Uuid::new_v4());
            let noted = handed_out_with(&cache, &key_secrets, to_another, at(2)).await?;
            assert_eq!(noted, set_of([]));
        }
        Ok(())
    }

    /// The secret that the server encrypts with can be changed, as the database's are.
    #[tokio::test]
    async fn a_note_is_read_with_the_earlier_encryption_secret_too() -> TestResult {
        let earlier = KeySecrets::new("the-earlier-one", None);
        let ids = (Uuid::new_v4(), Uuid::new_v4());
        let now = Utc::now();
        for cache in each_server_cache().await? {
            let filled_in = [(ids.0, set_of(["a-value"]))];
            note_handed_out(&cache, &earlier, ids.1, &filled_in, now).await;
            let previous = Some("the-earlier-one".to_string());
            let changed = KeySecrets::new("the-one-of-today", previous);
            let noted = handed_out_with(&cache, &changed, ids, now).await?;
            assert_eq!(noted, set_of(["a-value"]));
            let without = KeySecrets::new("the-one-of-today", None);
            let noted = handed_out_with(&cache, &without, ids, now).await?;
            assert_eq!(noted, set_of([]));
        }
        Ok(())
    }

    /// Monitors are handed out without a note where the cache does not answer, and what a check
    /// was made with is then not known to be nothing.
    #[tokio::test]
    async fn a_cache_that_does_not_answer_holds_no_monitor_up() {
        let key_secrets = KeySecrets::new("a-secret-of-the-server", None);
        let ids = (Uuid::new_v4(), Uuid::new_v4());
        let filled_in = [(ids.0, set_of(["a-value"]))];
        note_handed_out(&ValkeyAway, &key_secrets, ids.1, &filled_in, Utc::now()).await;
        let noted = handed_out_with(&ValkeyAway, &key_secrets, ids, Utc::now()).await;
        assert!(noted.is_err());
    }

    #[test]
    fn a_value_that_is_handed_out_every_minute_is_written_down_once_an_hour() {
        let values = set_of(["one", "two"]);
        let minutes = |minutes: i64| minutes * 60_000;
        let note = with_values(Note::new(), &values, 0).unwrap_or_default();
        assert_eq!(note.len(), 2);
        assert_eq!(with_values(note.clone(), &values, minutes(60)), None);
        let again = with_values(note.clone(), &values, minutes(61)).unwrap_or_default();
        assert!(again.values().all(|until| *until > minutes(26 * 60)));
        // One that is new is written down at once.
        let more = set_of(["one", "three"]);
        let noted = with_values(note, &more, minutes(1)).unwrap_or_default();
        assert_eq!(noted.len(), 3);
    }

    #[test]
    fn what_a_note_holds_has_a_limit() {
        let [a, b, c] = ["a", "b", "c"].map(|letter| letter.repeat(MOST_BYTES / 2));
        let noted = |note: Option<Note>| note.map(|note| note.into_keys().collect::<Vec<_>>());
        let first = with_values(Note::new(), &BTreeSet::from([a.clone(), b]), 0);
        // Those that were handed out last are kept.
        let two_hours_later = 2 * 60 * 60_000;
        let values = BTreeSet::from([a.clone(), c.clone()]);
        let then = with_values(first.unwrap_or_default(), &values, two_hours_later);
        assert_eq!(noted(then), Some(vec![a, c]));
        let too_long = BTreeSet::from(["d".repeat(MOST_BYTES + 1), "short".to_string()]);
        let then = with_values(Note::new(), &too_long, 0);
        assert_eq!(noted(then), Some(vec!["short".to_string()]));
    }
}
