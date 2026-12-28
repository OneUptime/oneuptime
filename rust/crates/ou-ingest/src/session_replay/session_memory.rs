//! What a server has to know of the earlier pieces of a recording to keep the next one: the form
//! fields of the page, since what is typed into one names it by its id alone, what the first
//! pieces said of the session and of its visitor, and when it began.
//!
//! Any server of an installation can take the next piece, and the one that took the last can have
//! been restarted since. So it is kept in the server's cache, which they share (#17814). What a
//! server has seen itself it keeps in its own memory too, and goes on with that while the cache
//! does not answer.

use super::session_span::{SessionSpan, PIECES_COME_WITHIN};
use super::*;
use ou_cache::{AtomicCacheBackend, CacheBackend, CacheError, LocalCacheBackend, ServerCache};
use ou_telemetry::replay_footage::ReplayChunk;
use serde::de::DeserializeOwned;
use std::time::Duration;

/// The form fields of a page: its project, application, session and tab follow. A tab has another
/// id for every page that it loads.
const FORM_FIELDS_KEY_PREFIX: &str = "replay:form-fields:";
/// What is known of a session: its project, application and id follow.
const SESSION_CARRY_KEY_PREFIX: &str = "replay:session-carry:";

/// Longer than a session can last, with its last pieces still on their way.
const KEPT_FOR: Duration = Duration::from_secs(SESSION_SIDECAR_TTL_SECONDS);

/// The most fidelity notices kept of a session.
const MAX_FIDELITY_NOTICES: usize = 32;

/// The most tabs of a session of which it is known which pieces are counted. A page that loads
/// is a new tab, and what a tab sends again it sends soon after the first time.
const MAX_TABS_COUNTED: usize = 50;

pub(super) fn form_fields_key(
    project_id: &str,
    rum_application_id: &str,
    env: &SessionReplayChunkEnvelope,
) -> String {
    let (session, tab) = (&env.session_id, &env.tab_id);
    format!("{FORM_FIELDS_KEY_PREFIX}{project_id}:{rum_application_id}:{session}:{tab}")
}

pub(super) fn session_carry_key(
    project_id: &str,
    rum_application_id: &str,
    env: &SessionReplayChunkEnvelope,
) -> String {
    let session = &env.session_id;
    format!("{SESSION_CARRY_KEY_PREFIX}{project_id}:{rum_application_id}:{session}")
}

pub(super) fn session_start_key(
    project_id: &str,
    rum_application_id: &str,
    env: &SessionReplayChunkEnvelope,
) -> String {
    let session = &env.session_id;
    format!("{SESSION_START_KEY_PREFIX}{project_id}:{rum_application_id}:{session}")
}

/// The span of a session that `cache` holds under `key`.
async fn held_span(
    cache: &(impl CacheBackend + ?Sized),
    key: &str,
) -> Result<Option<SessionSpan>, CacheError> {
    let text = cache.get(key).await?;
    Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
}

/// The span of a session that was said first to `cache`: `said`, when it holds none yet.
async fn first_said(
    cache: &(impl CacheBackend + AtomicCacheBackend + ?Sized),
    key: &str,
    said: SessionSpan,
) -> Result<SessionSpan, CacheError> {
    if let Some(first) = held_span(cache, key).await? {
        return Ok(first);
    }
    let Ok(text) = serde_json::to_string(&said) else {
        return Ok(said);
    };
    if cache.set_if_absent(key, text, PIECES_COME_WITHIN).await? {
        return Ok(said);
    }
    // Another piece was taken in between.
    Ok(held_span(cache, key).await?.unwrap_or(said))
}

/// What is known under a key of the memory.
pub(super) trait Remembered: Serialize + DeserializeOwned + Default {
    /// Adds what is known of the same elsewhere.
    fn take_in(&mut self, other: Self);
}

impl Remembered for ReplayFormFields {
    fn take_in(&mut self, other: Self) {
        self.merge(other);
    }
}

/// A key of the memory, and what the cache held there when it was read.
#[derive(Debug)]
pub(super) struct Recalled {
    key: String,
    in_cache: Result<Option<String>, CacheError>,
}

impl Recalled {
    fn in_cache(&self) -> Option<&str> {
        self.in_cache.as_ref().ok()?.as_deref()
    }
}

/// What the servers of an installation know of the recordings under way.
#[derive(Debug, Clone)]
pub(super) struct SessionMemory {
    cache: Arc<dyn ServerCache>,
    own: Arc<LocalCacheBackend>,
    /// Held while something is added to the server's own: of two pieces at once, both count.
    adding: Arc<tokio::sync::Mutex<()>>,
}

impl SessionMemory {
    /// That of the servers which share `cache`.
    pub(super) fn new(cache: Arc<dyn ServerCache>) -> Self {
        Self {
            cache,
            own: Arc::new(LocalCacheBackend::new(MAX_REMEMBERED_IN_PROCESS)),
            adding: Arc::default(),
        }
    }

    /// When the session at `key` began and until when it is kept: as the first piece of it said
    /// that any server took, which is `said` when this one is the first.
    pub(super) async fn span(&self, key: String, said: SessionSpan) -> SessionSpan {
        let own = first_said(self.own.as_ref(), &key, said).await;
        let said = own.unwrap_or(said);
        match first_said(self.cache.as_ref(), &key, said).await {
            Ok(agreed) => {
                if agreed != said {
                    self.keep_span(&key, agreed).await;
                }
                agreed
            }
            Err(error) => {
                tracing::debug!(%error, key, "The cache does not say when a recording began, so this server goes on with what it has seen itself");
                said
            }
        }
    }

    /// Goes on with what the servers agreed on, also when the cache does not answer.
    async fn keep_span(&self, key: &str, agreed: SessionSpan) {
        if let Ok(text) = serde_json::to_string(&agreed) {
            let _ = self.own.set(key, text, PIECES_COME_WITHIN).await;
        }
    }

    /// What the cache holds under `key`, to add to it.
    pub(super) async fn read(&self, key: String) -> Recalled {
        let in_cache = self.cache.get(&key).await;
        if let Err(error) = &in_cache {
            tracing::debug!(%error, key, "The cache does not say what is known of a recording, so this server goes on with what it has seen itself");
        }
        Recalled { key, in_cache }
    }

    /// What is known under `key`.
    pub(super) async fn recall<T: Remembered>(&self, key: String) -> (Recalled, T) {
        let recalled = self.read(key).await;
        let known = self.known(&recalled).await;
        (recalled, known)
    }

    /// What the cache held under a key, with what this server has seen itself.
    async fn known<T: Remembered>(&self, recalled: &Recalled) -> T {
        let in_cache = recalled.in_cache();
        let own = self.own.get(&recalled.key).await.unwrap_or_default();
        let own = own.as_deref().filter(|own| Some(*own) != in_cache);
        let mut known = T::default();
        for held in in_cache.into_iter().chain(own) {
            match serde_json::from_str(held) {
                Ok(held) => known.take_in(held),
                Err(error) => {
                    tracing::debug!(%error, key = recalled.key, "What is known of a recording cannot be read");
                }
            }
        }
        known
    }

    /// Adds to what is known under a key that was recalled, and keeps it: all that is known then.
    pub(super) async fn add<T: Remembered>(
        &self,
        recalled: Recalled,
        add: impl FnOnce(&mut T),
    ) -> T {
        let adding = self.adding.lock().await;
        let mut known: T = self.known(&recalled).await;
        add(&mut known);
        let Ok(text) = serde_json::to_string(&known) else {
            return known;
        };
        let _ = self.own.set(&recalled.key, text.clone(), KEPT_FOR).await;
        drop(adding);
        // Not over what the other servers know, when the cache could not say what that is.
        let is_news = recalled.in_cache.is_ok() && recalled.in_cache() != Some(text.as_str());
        if is_news {
            if let Err(error) = self.cache.set(&recalled.key, text, KEPT_FOR).await {
                tracing::debug!(%error, key = recalled.key, "What is known of a recording could not be kept for the other servers");
            }
        }
        known
    }
}

/// Whether the chunk shows something of the visit.
fn has_footage(env: &SessionReplayChunkEnvelope) -> bool {
    let length_ms = env
        .chunk_end_offset_ms
        .saturating_sub(env.chunk_start_offset_ms);
    ReplayChunk {
        event_count: i64::from(env.event_count),
        recorder_kind: &env.recorder_kind,
        is_final: env.is_final,
        has_full_snapshot: env.has_full_snapshot,
        length_ms: i64::try_from(length_ms).unwrap_or(i64::MAX),
    }
    .has_footage()
}

/// Adds the `items` that `list` does not have yet, up to `most` in all.
fn add_new<T: PartialEq + Clone>(list: &mut Vec<T>, items: &[T], most: usize) {
    for item in items {
        if list.len() < most && !list.contains(item) {
            list.push(item.clone());
        }
    }
}

/// Which pieces of a tab are counted: a bit for each number.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct CountedPieces {
    tab: String,
    numbers: Vec<u64>,
}

impl CountedPieces {
    /// Notes that the piece `number` is counted. Whether it was not yet.
    fn count(&mut self, number: u32) -> bool {
        // Nothing sends more: the gate lets no piece in that has a higher number.
        if number >= MAX_SESSION_REPLAY_CHUNKS_PER_SESSION {
            return true;
        }
        let (word, bit) = (number as usize / 64, 1_u64 << (number % 64));
        if self.numbers.len() <= word {
            self.numbers.resize(word + 1, 0);
        }
        let is_new = self.numbers[word] & bit == 0;
        self.numbers[word] |= bit;
        is_new
    }

    /// Adds the pieces that `other` counted of the same tab.
    fn take_in(&mut self, other: &Self) {
        if self.numbers.len() < other.numbers.len() {
            self.numbers.resize(other.numbers.len(), 0);
        }
        for (word, counted) in self.numbers.iter_mut().zip(&other.numbers) {
            *word |= counted;
        }
    }
}

/// What the pieces of a session so far say of it, for the header row that each of them writes
/// (matches Node's `SessionHeaderCarry` in `SessionReplayIngestService.ts`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct SessionHeaderCarry {
    pub(super) error_count: i32,
    pub(super) rage_click_count: i32,
    pub(super) dead_click_count: i32,
    pub(super) error_click_count: i32,
    pub(super) refresh_rage_count: i32,
    pub(super) custom_signal_count: i32,
    pub(super) custom_signal_frustration_count: i32,
    pub(super) custom_signal_names: Vec<String>,
    pub(super) page_count: i32,
    pub(super) click_count: i32,
    pub(super) custom_event_count: i32,
    pub(super) event_count: i64,
    pub(super) payload_bytes: i64,
    pub(super) chunk_count: i32,
    pub(super) max_chunk_index: i32,
    /// The pieces that are counted, the tab that sent something last at the end.
    counted: Vec<CountedPieces>,
    pub(super) chunk_end_offset_ms: u64,
    /// Where the last chunk ends that there is something to play in.
    pub(super) footage_end_offset_ms: u64,
    pub(super) routes: Vec<String>,
    pub(super) trace_ids: Vec<String>,
    pub(super) fidelity_notices: Vec<String>,
    pub(super) full_snapshot_chunk_indexes: Vec<i32>,
    pub(super) entry_url: String,
    pub(super) exit_url: String,
    pub(super) browser_name: String,
    pub(super) browser_version: String,
    pub(super) os_name: String,
    pub(super) device_type: String,
    pub(super) viewport_width: i32,
    pub(super) viewport_height: i32,
    pub(super) app_version: String,
    pub(super) trigger_reason: String,
    pub(super) visitor_id: String,
    pub(super) identified_user_key: String,
    pub(super) identified_user_label: String,
    pub(super) identified_user_traits: BTreeMap<String, String>,
    pub(super) tags: BTreeMap<String, String>,
    pub(super) capabilities: Vec<String>,
}

impl SessionHeaderCarry {
    /// Notes that a piece is counted. Whether it was not yet.
    fn count_piece(&mut self, tab: &str, number: u32) -> bool {
        let at = self.counted.iter().position(|of| of.tab == tab);
        let mut pieces = at.map_or_else(
            || CountedPieces {
                tab: tab.to_string(),
                numbers: Vec::new(),
            },
            |at| self.counted.remove(at),
        );
        let is_new = pieces.count(number);
        self.counted.push(pieces);
        self.forget_old_tabs();
        is_new
    }

    fn forget_old_tabs(&mut self) {
        let too_many = self.counted.len().saturating_sub(MAX_TABS_COUNTED);
        self.counted.drain(..too_many);
    }

    /// Adds what a piece of the recording says. One that is counted already says nothing new: a
    /// recorder sends a piece again when it had no answer to it, or when another piece of the
    /// same request could not be stored.
    pub(super) fn add_piece(&mut self, piece: &ProvisionalHeaderInput<'_>) {
        let env = piece.env;
        if !self.count_piece(&env.tab_id, env.chunk_index) {
            return;
        }
        let chunk_index = i32::try_from(env.chunk_index).unwrap_or(i32::MAX);
        self.chunk_count = self.chunk_count.saturating_add(1);
        self.max_chunk_index = self.max_chunk_index.max(chunk_index);
        self.event_count = self.event_count.saturating_add(i64::from(env.event_count));
        self.payload_bytes = self
            .payload_bytes
            .saturating_add(i64::try_from(env.payload_bytes).unwrap_or(0));
        let signals = &env.signals;
        for (count, more) in [
            (&mut self.error_count, signals.error_count),
            (&mut self.rage_click_count, signals.rage_click_count),
            (&mut self.dead_click_count, signals.dead_click_count),
            (&mut self.error_click_count, signals.error_click_count),
            (&mut self.refresh_rage_count, signals.refresh_rage_count),
            (&mut self.click_count, signals.click_count),
            (&mut self.page_count, signals.route_count),
            (&mut self.custom_event_count, signals.custom_event_count),
            (&mut self.custom_signal_count, signals.custom_signal_count),
            (
                &mut self.custom_signal_frustration_count,
                signals.custom_signal_frustration_count,
            ),
        ] {
            *count = count.saturating_add(more);
        }
        self.chunk_end_offset_ms = self.chunk_end_offset_ms.max(env.chunk_end_offset_ms);
        if has_footage(env) {
            self.footage_end_offset_ms = self.footage_end_offset_ms.max(env.chunk_end_offset_ms);
        }
        add_new(
            &mut self.custom_signal_names,
            &signals.custom_signal_names,
            MAX_CUSTOM_SIGNAL_NAMES,
        );
        add_new(
            &mut self.routes,
            piece.chunk_routes,
            PROVISIONAL_HEADER_MAX_ROUTES,
        );
        add_new(
            &mut self.trace_ids,
            &env.trace_ids,
            PROVISIONAL_HEADER_MAX_TRACE_IDS,
        );
        add_new(
            &mut self.fidelity_notices,
            &env.fidelity_notices,
            MAX_FIDELITY_NOTICES,
        );
        if env.has_full_snapshot {
            add_new(
                &mut self.full_snapshot_chunk_indexes,
                &[chunk_index],
                usize::MAX,
            );
            self.full_snapshot_chunk_indexes.sort_unstable();
        }
        if !env.capabilities.is_empty() {
            self.capabilities.clone_from(&env.capabilities);
        }
        if !piece.chunk_url.is_empty() {
            self.exit_url = piece.chunk_url.to_string();
        }
        self.know_the_trigger(&env.trigger_reason);
        if let Some(meta) = &env.meta {
            self.add_visitor(meta, piece);
        }
        // Without a word of where the session began, it is the first page seen of it.
        if self.entry_url.is_empty() {
            let first_seen = self.routes.first().map_or(piece.chunk_url, String::as_str);
            self.entry_url = first_seen.to_string();
        }
        if self.exit_url.is_empty() {
            self.exit_url.clone_from(&self.entry_url);
        }
    }

    /// Why the session is recorded: the first reason that is more than the sample.
    fn know_the_trigger(&mut self, reason: &str) {
        if self.trigger_reason.is_empty()
            || (self.trigger_reason == "sampled" && !matches!(reason, "" | "sampled"))
        {
            self.trigger_reason = reason.to_string();
        }
    }

    /// Adds what a piece says of the visitor, as a page's first and last one do.
    fn add_visitor(&mut self, meta: &SessionReplayChunkMeta, piece: &ProvisionalHeaderInput<'_>) {
        if self.entry_url.is_empty() && !meta.entry_url.is_empty() {
            self.entry_url = scrub_replay_url(&meta.entry_url);
        }
        for (known, said) in [
            (&mut self.browser_name, &meta.browser_name),
            (&mut self.browser_version, &meta.browser_version),
            (&mut self.os_name, &meta.os_name),
            (&mut self.device_type, &meta.device_type),
        ] {
            if !said.is_empty() {
                known.clone_from(said);
            }
        }
        if meta.viewport_width > 0 {
            self.viewport_width = meta.viewport_width;
        }
        if meta.viewport_height > 0 {
            self.viewport_height = meta.viewport_height;
        }
        if let Some(version) = &meta.app_version {
            self.app_version.clone_from(version);
        }
        if let Some(visitor_id) = &meta.visitor_id {
            self.visitor_id.clone_from(visitor_id);
        }
        if !meta.tags.is_empty() {
            self.tags = piece.scrubbed_tags.unwrap_or(&meta.tags).clone();
        }
        if !piece.capture_user_identity {
            return;
        }
        if let Some(user_ref) = &meta.identified_user_ref {
            if is_usable_user_ref(user_ref) {
                let key =
                    derive_identified_user_key(piece.encryption_secret, piece.project_id, user_ref);
                let is_same_person = self.identified_user_key == key;
                self.identified_user_key = key;
                self.identified_user_label =
                    user_ref.trim().chars().take(MAX_USER_REF_LEN).collect();
                if !meta.identified_user_traits.is_empty() {
                    self.identified_user_traits = meta.identified_user_traits.clone();
                } else if !is_same_person {
                    self.identified_user_traits.clear();
                }
            }
        } else if !meta.identified_user_traits.is_empty() && !self.identified_user_key.is_empty() {
            self.identified_user_traits = meta.identified_user_traits.clone();
        }
    }
}

impl Remembered for SessionHeaderCarry {
    /// Of a session that two servers took pieces of: the most that either counted, and all that
    /// either saw. What can change is as the one says that counted more pieces, since it is the
    /// newer; and where that one says nothing, as the other does.
    fn take_in(&mut self, mut other: Self) {
        if other.chunk_count > self.chunk_count {
            std::mem::swap(self, &mut other);
        }
        for (count, counted) in [
            (&mut self.error_count, other.error_count),
            (&mut self.rage_click_count, other.rage_click_count),
            (&mut self.dead_click_count, other.dead_click_count),
            (&mut self.error_click_count, other.error_click_count),
            (&mut self.refresh_rage_count, other.refresh_rage_count),
            (&mut self.click_count, other.click_count),
            (&mut self.custom_event_count, other.custom_event_count),
            (&mut self.custom_signal_count, other.custom_signal_count),
            (
                &mut self.custom_signal_frustration_count,
                other.custom_signal_frustration_count,
            ),
            (&mut self.page_count, other.page_count),
            (&mut self.max_chunk_index, other.max_chunk_index),
        ] {
            *count = (*count).max(counted);
        }
        let since = std::mem::replace(&mut self.counted, other.counted);
        for mut pieces in since {
            if let Some(at) = self.counted.iter().position(|of| of.tab == pieces.tab) {
                pieces.take_in(&self.counted.remove(at));
            }
            self.counted.push(pieces);
        }
        self.forget_old_tabs();
        self.event_count = self.event_count.max(other.event_count);
        self.payload_bytes = self.payload_bytes.max(other.payload_bytes);
        self.chunk_end_offset_ms = self.chunk_end_offset_ms.max(other.chunk_end_offset_ms);
        self.footage_end_offset_ms = self.footage_end_offset_ms.max(other.footage_end_offset_ms);
        for (seen, before, most) in [
            (
                &mut self.custom_signal_names,
                other.custom_signal_names,
                MAX_CUSTOM_SIGNAL_NAMES,
            ),
            (
                &mut self.routes,
                other.routes,
                PROVISIONAL_HEADER_MAX_ROUTES,
            ),
            (
                &mut self.trace_ids,
                other.trace_ids,
                PROVISIONAL_HEADER_MAX_TRACE_IDS,
            ),
            (
                &mut self.fidelity_notices,
                other.fidelity_notices,
                MAX_FIDELITY_NOTICES,
            ),
        ] {
            let since = std::mem::replace(seen, before);
            add_new(seen, &since, most);
        }
        add_new(
            &mut self.full_snapshot_chunk_indexes,
            &other.full_snapshot_chunk_indexes,
            usize::MAX,
        );
        self.full_snapshot_chunk_indexes.sort_unstable();
        self.know_the_trigger(&other.trigger_reason);
        for (known, said) in [
            (&mut self.entry_url, other.entry_url),
            (&mut self.exit_url, other.exit_url),
            (&mut self.browser_name, other.browser_name),
            (&mut self.browser_version, other.browser_version),
            (&mut self.os_name, other.os_name),
            (&mut self.device_type, other.device_type),
            (&mut self.app_version, other.app_version),
            (&mut self.visitor_id, other.visitor_id),
        ] {
            if known.is_empty() {
                *known = said;
            }
        }
        if self.viewport_width == 0 {
            self.viewport_width = other.viewport_width;
            self.viewport_height = other.viewport_height;
        }
        if self.identified_user_key.is_empty() {
            self.identified_user_key = other.identified_user_key;
            self.identified_user_label = other.identified_user_label;
            self.identified_user_traits = other.identified_user_traits;
        }
        if self.tags.is_empty() {
            self.tags = other.tags;
        }
        if self.capabilities.is_empty() {
            self.capabilities = other.capabilities;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::testing::ValkeyAway;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn known(facts: Value) -> Result<SessionHeaderCarry, serde_json::Error> {
        serde_json::from_value(facts)
    }

    /// Two servers that each took pieces of a session agree on it, whichever of them asks: what
    /// either counted and saw, and what can change as the newer one says.
    #[test]
    fn two_servers_agree_on_a_session() -> TestResult {
        let older = known(json!({
            "chunkCount": 3, "errorCount": 2, "clickCount": 1, "eventCount": 30,
            "chunkEndOffsetMs": 3_000, "footageEndOffsetMs": 3_000, "maxChunkIndex": 2,
            "routes": ["/a", "/b"], "fullSnapshotChunkIndexes": [0],
            "entryUrl": "/a", "exitUrl": "/b", "browserName": "Firefox", "appVersion": "1.2.3",
            "viewportWidth": 1280, "viewportHeight": 720, "triggerReason": "error",
            "identifiedUserKey": "k", "identifiedUserLabel": "visitor-7",
            "identifiedUserTraits": { "plan": "team" }, "tags": { "region": "north" },
        }))?;
        let newer = known(json!({
            "chunkCount": 5, "errorCount": 1, "clickCount": 4, "eventCount": 50,
            "chunkEndOffsetMs": 9_000, "footageEndOffsetMs": 8_000, "maxChunkIndex": 6,
            "routes": ["/b", "/c"], "fullSnapshotChunkIndexes": [0, 5],
            "entryUrl": "/a", "exitUrl": "/c", "appVersion": "1.2.4", "triggerReason": "sampled",
        }))?;
        let agreed = serde_json::to_value(known(json!({
            "chunkCount": 5, "errorCount": 2, "clickCount": 4, "eventCount": 50,
            "chunkEndOffsetMs": 9_000, "footageEndOffsetMs": 8_000, "maxChunkIndex": 6,
            "routes": ["/a", "/b", "/c"], "fullSnapshotChunkIndexes": [0, 5],
            "entryUrl": "/a", "exitUrl": "/c", "browserName": "Firefox", "appVersion": "1.2.4",
            "viewportWidth": 1280, "viewportHeight": 720, "triggerReason": "error",
            "identifiedUserKey": "k", "identifiedUserLabel": "visitor-7",
            "identifiedUserTraits": { "plan": "team" }, "tags": { "region": "north" },
        }))?)?;
        for (one, other) in [(&older, &newer), (&newer, &older)] {
            let mut one = one.clone();
            one.take_in(other.clone());
            assert_eq!(serde_json::to_value(one)?, agreed);
        }
        Ok(())
    }

    /// What two servers counted of a session is known together, and of its pages the newest: a
    /// piece that either has seen is not new.
    #[test]
    fn a_piece_that_either_server_counted_is_not_new() {
        let piece = |tab: usize, number: u32| (format!("page {tab}"), number);
        let count = |known: &mut SessionHeaderCarry, (tab, number): (String, u32)| {
            known.chunk_count += 1;
            known.count_piece(&tab, number)
        };
        let (mut one, mut other) = <(SessionHeaderCarry, SessionHeaderCarry)>::default();
        for (is_the_one, of) in [
            (true, piece(1, 0)),
            (true, piece(1, 130)),
            (false, piece(1, 1)),
            (false, piece(2, 0)),
            (false, piece(1, 479)),
        ] {
            let known = if is_the_one { &mut one } else { &mut other };
            assert!(count(known, of.clone()), "{of:?}");
            assert!(!count(known, of.clone()), "{of:?}");
        }
        one.take_in(other);
        for of in [
            piece(1, 0),
            piece(1, 1),
            piece(1, 130),
            piece(1, 479),
            piece(2, 0),
        ] {
            assert!(!count(&mut one, of.clone()), "{of:?}");
        }
        assert!(count(&mut one, piece(1, 2)));

        // Of a visit that loads page after page, the last ones are remembered.
        for tab in 3..200 {
            assert!(count(&mut one, piece(tab, 0)));
        }
        assert_eq!(one.counted.len(), MAX_TABS_COUNTED);
        assert!(!count(&mut one, piece(199, 0)) && !count(&mut one, piece(150, 0)));
        assert!(count(&mut one, piece(1, 0)));
    }

    /// Two pieces that one server takes at the same time both count.
    #[tokio::test]
    async fn two_pieces_at_once_both_count() {
        let memory = SessionMemory::new(Arc::new(LocalCacheBackend::new(10)));
        let recall = || memory.recall::<SessionHeaderCarry>("visit".to_string());
        let ((one, _), (other, _)) = tokio::join!(recall(), recall());
        let count = |known: &mut SessionHeaderCarry| known.chunk_count += 1;
        tokio::join!(memory.add(one, count), memory.add(other, count));
        assert_eq!(recall().await.1.chunk_count, 2);
    }

    /// Pieces of one session that several servers take at the same time say one start and one
    /// expiry, and so does a piece that comes later: what the first of them said. A server that
    /// the cache does not answer goes on with what it said itself, and takes over what the others
    /// agreed on once it answers.
    #[tokio::test]
    async fn every_piece_says_the_same_start_and_expiry() -> TestResult {
        let at = |text: &str| text.parse::<DateTime<Utc>>();
        let first = SessionSpan {
            began: at("2026-05-01T10:00:00Z")?,
            kept_until: at("2026-05-08T10:00:00Z")?,
        };
        let another = SessionSpan {
            began: at("2026-05-01T10:00:07Z")?,
            kept_until: at("2026-05-31T10:00:07Z")?,
        };
        let key = || "visit".to_string();
        let shared = Arc::new(LocalCacheBackend::new(10));
        let one = SessionMemory::new(shared.clone());
        let two = SessionMemory::new(shared.clone());
        let (by_one, by_two) = tokio::join!(one.span(key(), first), two.span(key(), another));
        assert_eq!(by_one, by_two);
        assert!([first, another].contains(&by_one));
        for memory in [&one, &two, &SessionMemory::new(shared.clone())] {
            assert_eq!(memory.span(key(), another).await, by_one);
            assert_eq!(memory.span(key(), first).await, by_one);
        }

        let alone = SessionMemory::new(Arc::new(ValkeyAway));
        assert_eq!(alone.span(key(), another).await, another);
        assert_eq!(alone.span(key(), first).await, another);
        let answers_again = SessionMemory {
            cache: shared,
            ..alone
        };
        assert_eq!(answers_again.span(key(), another).await, by_one);
        let away_again = SessionMemory {
            cache: Arc::new(ValkeyAway),
            ..answers_again
        };
        assert_eq!(away_again.span(key(), another).await, by_one);
        Ok(())
    }

    /// What the cache could not say is not written over: the other servers know more.
    #[tokio::test]
    async fn an_unread_cache_is_not_written_over() -> TestResult {
        let cache = Arc::new(LocalCacheBackend::new(10));
        let others = json!({ "chunkCount": 4, "browserName": "Firefox" }).to_string();
        cache.set("visit", others.clone(), KEPT_FOR).await?;
        let memory = SessionMemory::new(cache.clone());
        let unread = Recalled {
            key: "visit".to_string(),
            in_cache: Err(CacheError::Away("it does not answer".to_string())),
        };
        let count = |known: &mut SessionHeaderCarry| known.chunk_count += 1;
        assert_eq!(memory.add(unread, count).await.chunk_count, 1);
        assert_eq!(cache.get("visit").await?, Some(others));

        let (_, known) = memory
            .recall::<SessionHeaderCarry>("visit".to_string())
            .await;
        assert_eq!(
            (known.chunk_count, known.browser_name.as_str()),
            (4, "Firefox")
        );
        Ok(())
    }
}
