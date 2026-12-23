//! Yjs awareness decoding, server-side identity stamping, leave encoding, and
//! per-room client-ID ownership tracking for collaborative postmortems
//! (Node's `PostmortemAwareness.ts`, `PostmortemAwarenessOwnership.ts`, and
//! `DistinctColor.ts`, #12071, #12109).

use crate::rooms::postmortem_document_room_id;
use ou_cache::{AtomicCacheBackend, CacheBackend, DistributedLock, LockLease, ValkeyCacheBackend};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// Maximum awareness clients allowed in a single update (`MAX_AWARENESS_CLIENTS_PER_UPDATE`).
pub const MAX_AWARENESS_CLIENTS_PER_UPDATE: usize = 16;

/// Default Valkey key prefix matching Node's `POSTMORTEM_AWARENESS_CLAIM_KEY_PREFIX` (#12109).
pub const POSTMORTEM_AWARENESS_CLAIM_KEY_PREFIX: &str =
    "oneuptime:realtime:postmortem:awareness-claim";

/// Claim TTL in Valkey without an awareness update or periodic refresh (`60_000 ms`, #12109).
pub const POSTMORTEM_AWARENESS_CLAIM_TTL_MS: u64 = 60_000;

/// Interval for renewing live local awareness claims in Valkey (`20_000 ms`, #12109).
pub const POSTMORTEM_AWARENESS_CLAIM_REFRESH_INTERVAL_MS: u64 = 20_000;

/// Curated palette matching Node's `DISTINCT_COLORS` (`Common/Utils/DistinctColor.ts`).
pub const DISTINCT_COLORS: [&str; 10] = [
    "#6366f1", // Indigo500
    "#d97706", // Amber600
    "#0d9488", // Teal600
    "#ec4899", // Pink500
    "#65a30d", // Lime600
    "#0284c7", // Sky600
    "#ef4444", // Red500
    "#a855f7", // Purple500
    "#16a34a", // Green600
    "#d946ef", // Fuchsia500
];

/// Deterministic cursor/record color matching Node's `pickColorForName` (`DistinctColor.ts`).
pub fn pick_color_for_name(name: &str) -> &'static str {
    let mut hash: i32 = 0;
    for unit in name.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    let abs = hash.unsigned_abs() as usize;
    DISTINCT_COLORS[abs % DISTINCT_COLORS.len()]
}

/// Server-verified person stamped into every awareness entry (`AwarenessPerson`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwarenessPerson {
    /// Lowercased authenticated user UUID.
    pub id: String,
    /// Display name (or email fallback) loaded from the account.
    pub name: String,
    /// Deterministic hex color derived from `id`.
    pub color: String,
}

impl AwarenessPerson {
    /// Builds an [`AwarenessPerson`] from `user_id` and optional display name/email,
    /// matching Node's `PostmortemCollaboration.describePerson`.
    pub fn from_user_id(user_id: &str, name: Option<&str>) -> Self {
        let normalized_id = user_id.trim().to_ascii_lowercase();
        let color = pick_color_for_name(&normalized_id).to_string();
        Self {
            id: normalized_id,
            name: name.unwrap_or_default().to_string(),
            color,
        }
    }
}

/// One client entry decoded from a `y-protocols/awareness` binary update (`AwarenessEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwarenessEntry {
    /// Yjs awareness client ID.
    pub client_id: u64,
    /// Monotonic client awareness clock.
    pub clock: u64,
    /// Client state JSON object, or `None` when the client announced it left (`null`).
    pub state: Option<Map<String, Value>>,
}

struct BinaryDecoder<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> BinaryDecoder<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn has_content(&self) -> bool {
        self.pos < self.bytes.len()
    }

    fn read_var_uint(&mut self) -> Option<u64> {
        let mut num: u64 = 0;
        let mut shift: u32 = 0;
        loop {
            let byte = *self.bytes.get(self.pos)?;
            self.pos += 1;
            if shift > 56 {
                return None;
            }
            let low = u64::from(byte & 0x7f);
            // Reject values that would overflow u64.
            if shift == 63 && low > 1 {
                return None;
            }
            num |= low.checked_shl(shift)?;
            if byte < 0x80 {
                return Some(num);
            }
            shift += 7;
        }
    }

    fn read_var_string(&mut self) -> Option<&'a str> {
        let len = usize::try_from(self.read_var_uint()?).ok()?;
        let end = self.pos.checked_add(len)?;
        let slice = self.bytes.get(self.pos..end)?;
        self.pos = end;
        std::str::from_utf8(slice).ok()
    }
}

fn write_var_uint(out: &mut Vec<u8>, mut value: u64) {
    while value > 0x7f {
        out.push(0x80 | ((value & 0x7f) as u8));
        value >>= 7;
    }
    out.push((value & 0x7f) as u8);
}

fn write_var_string(out: &mut Vec<u8>, text: &str) {
    write_var_uint(out, text.len() as u64);
    out.extend_from_slice(text.as_bytes());
}

/// Decodes a `y-protocols` awareness binary update (`readAwarenessUpdate`).
/// Returns `None` on malformed framing, >[`MAX_AWARENESS_CLIENTS_PER_UPDATE`] entries,
/// non-object/non-null JSON states, or trailing bytes.
pub fn read_awareness_update(update: &[u8]) -> Option<Vec<AwarenessEntry>> {
    let mut decoder = BinaryDecoder::new(update);
    let count = usize::try_from(decoder.read_var_uint()?).ok()?;
    if count > MAX_AWARENESS_CLIENTS_PER_UPDATE {
        return None;
    }
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let client_id = decoder.read_var_uint()?;
        let clock = decoder.read_var_uint()?;
        let raw_json = decoder.read_var_string()?;
        let parsed: Value = serde_json::from_str(raw_json).ok()?;
        let state = match parsed {
            Value::Null => None,
            Value::Object(map) => Some(map),
            _ => return None,
        };
        entries.push(AwarenessEntry {
            client_id,
            clock,
            state,
        });
    }
    if decoder.has_content() {
        return None;
    }
    Some(entries)
}

/// Encodes awareness entries back to `y-protocols` binary format (`writeAwarenessUpdate`).
pub fn write_awareness_update(entries: &[AwarenessEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    write_var_uint(&mut out, entries.len() as u64);
    for entry in entries {
        write_var_uint(&mut out, entry.client_id);
        write_var_uint(&mut out, entry.clock);
        let serialized = match &entry.state {
            None => "null".to_string(),
            Some(map) => Value::Object(map.clone()).to_string(),
        };
        write_var_string(&mut out, &serialized);
    }
    out
}

/// Overwrites `state.user` on every active entry with the server-verified `person`,
/// leaving `None` (left) entries untouched (`withAwarenessPerson`).
pub fn with_awareness_person(
    entries: &[AwarenessEntry],
    person: &AwarenessPerson,
) -> Vec<AwarenessEntry> {
    entries
        .iter()
        .map(|entry| match &entry.state {
            None => entry.clone(),
            Some(map) => {
                let mut next = map.clone();
                next.insert(
                    "user".to_string(),
                    json!({
                        "id": person.id,
                        "name": person.name,
                        "color": person.color,
                    }),
                );
                AwarenessEntry {
                    client_id: entry.client_id,
                    clock: entry.clock,
                    state: Some(next),
                }
            }
        })
        .collect()
}

/// Encodes an awareness update announcing that every `(client_id, last_clock)` left
/// (`state: null`, `clock + 1`, matching Node's `writeAwarenessLeft`).
pub fn write_awareness_left(clients: &[(u64, u64)]) -> Vec<u8> {
    let entries: Vec<AwarenessEntry> = clients
        .iter()
        .map(|&(client_id, clock)| AwarenessEntry {
            client_id,
            clock: clock.saturating_add(1),
            state: None,
        })
        .collect();
    write_awareness_update(&entries)
}

/// Released awareness clients for a postmortem room when a socket leaves or disconnects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleasedRoomAwareness {
    /// Project tenant UUID.
    pub tenant_id: String,
    /// Incident UUID.
    pub incident_id: String,
    /// `(client_id, last_clock)` pairs owned by the departing socket.
    pub clients: Vec<(u64, u64)>,
}

#[derive(Debug)]
struct SocketRoomClaims {
    tenant_id: String,
    incident_id: String,
    clients: HashMap<u64, u64>,
}

/// Tracks which socket owns each Yjs awareness `client_id` within every postmortem room
/// so one connected page cannot spoof, move, or remove another page's cursor, and so
/// departing sockets automatically emit `write_awareness_left` for all their cursors.
#[derive(Debug, Default)]
pub struct AwarenessOwnershipTracker {
    /// `room_id -> (client_id -> socket_id)`
    speakers: HashMap<String, HashMap<u64, String>>,
    /// `(socket_id, room_id) -> claimed clients and their last clocks`
    socket_rooms: HashMap<(String, String), SocketRoomClaims>,
}

impl AwarenessOwnershipTracker {
    /// Filters `entries` to those `socket_id` owns or may claim in `room_id`,
    /// rejecting any `client_id` currently owned by a different socket.
    pub fn claim(
        &mut self,
        room_id: &str,
        tenant_id: &str,
        incident_id: &str,
        socket_id: &str,
        entries: &[AwarenessEntry],
    ) -> Vec<AwarenessEntry> {
        let mut kept = Vec::with_capacity(entries.len());
        let room_speakers = self.speakers.entry(room_id.to_string()).or_default();
        let socket_entry = self
            .socket_rooms
            .entry((socket_id.to_string(), room_id.to_string()))
            .or_insert_with(|| SocketRoomClaims {
                tenant_id: tenant_id.to_string(),
                incident_id: incident_id.to_string(),
                clients: HashMap::new(),
            });

        for entry in entries {
            if let Some(owner) = room_speakers.get(&entry.client_id) {
                if owner != socket_id {
                    // Owned by another page: drop to prevent cursor spoofing/hijacking.
                    socket_entry.clients.remove(&entry.client_id);
                    continue;
                }
            }
            if entry.state.is_none() {
                if room_speakers
                    .get(&entry.client_id)
                    .is_some_and(|owner| owner == socket_id)
                {
                    room_speakers.remove(&entry.client_id);
                }
                socket_entry.clients.remove(&entry.client_id);
            } else {
                room_speakers.insert(entry.client_id, socket_id.to_string());
                socket_entry.clients.insert(entry.client_id, entry.clock);
            }
            kept.push(entry.clone());
        }

        if socket_entry.clients.is_empty() {
            self.socket_rooms
                .remove(&(socket_id.to_string(), room_id.to_string()));
        }
        if room_speakers.is_empty() {
            self.speakers.remove(room_id);
        }
        kept
    }

    /// Releases all awareness clients owned by `socket_id` in `room_id`.
    pub fn release_room(
        &mut self,
        socket_id: &str,
        room_id: &str,
    ) -> Option<ReleasedRoomAwareness> {
        let claims = self
            .socket_rooms
            .remove(&(socket_id.to_string(), room_id.to_string()))?;
        if let Some(room_speakers) = self.speakers.get_mut(room_id) {
            for client_id in claims.clients.keys() {
                if room_speakers
                    .get(client_id)
                    .is_some_and(|owner| owner == socket_id)
                {
                    room_speakers.remove(client_id);
                }
            }
            if room_speakers.is_empty() {
                self.speakers.remove(room_id);
            }
        }
        if claims.clients.is_empty() {
            return None;
        }
        let mut clients: Vec<(u64, u64)> = claims.clients.into_iter().collect();
        clients.sort_by_key(|&(client_id, _)| client_id);
        Some(ReleasedRoomAwareness {
            tenant_id: claims.tenant_id,
            incident_id: claims.incident_id,
            clients,
        })
    }

    /// Releases all awareness clients owned by `socket_id` across every postmortem room.
    pub fn release_socket(&mut self, socket_id: &str) -> Vec<ReleasedRoomAwareness> {
        let rooms: Vec<String> = self
            .socket_rooms
            .keys()
            .filter(|(sid, _)| sid == socket_id)
            .map(|(_, room)| room.clone())
            .collect();
        rooms
            .into_iter()
            .filter_map(|room| self.release_room(socket_id, &room))
            .collect()
    }

    /// Releases all awareness clients owned by `socket_id` in rooms belonging to `project_id`.
    pub fn release_project(
        &mut self,
        socket_id: &str,
        project_id: &str,
    ) -> Vec<ReleasedRoomAwareness> {
        let project_lower = project_id.trim().to_ascii_lowercase();
        let rooms: Vec<String> = self
            .socket_rooms
            .iter()
            .filter(|((sid, _), claims)| {
                sid == socket_id && claims.tenant_id.eq_ignore_ascii_case(&project_lower)
            })
            .map(|((_, room), _)| room.clone())
            .collect();
        rooms
            .into_iter()
            .filter_map(|room| self.release_room(socket_id, &room))
            .collect()
    }

    /// Returns the local socket owning `(room_id, client_id)` on this replica, if any.
    pub fn local_speaker(&self, room_id: &str, client_id: u64) -> Option<&str> {
        self.speakers
            .get(room_id)
            .and_then(|room| room.get(&client_id))
            .map(String::as_str)
    }

    /// Records a verified active claim in the local tracker.
    fn record_local_claim(
        &mut self,
        room_id: &str,
        tenant_id: &str,
        incident_id: &str,
        socket_id: &str,
        client_id: u64,
        clock: u64,
    ) {
        self.speakers
            .entry(room_id.to_string())
            .or_default()
            .insert(client_id, socket_id.to_string());
        let socket_entry = self
            .socket_rooms
            .entry((socket_id.to_string(), room_id.to_string()))
            .or_insert_with(|| SocketRoomClaims {
                tenant_id: tenant_id.to_string(),
                incident_id: incident_id.to_string(),
                clients: HashMap::new(),
            });
        socket_entry.clients.insert(client_id, clock);
    }

    /// Removes a local claim only when currently owned by `socket_id`.
    fn remove_local_claim_if_owned(&mut self, room_id: &str, client_id: u64, socket_id: &str) {
        if let Some(room_speakers) = self.speakers.get_mut(room_id) {
            if room_speakers
                .get(&client_id)
                .is_some_and(|owner| owner == socket_id)
            {
                room_speakers.remove(&client_id);
            }
            if room_speakers.is_empty() {
                self.speakers.remove(room_id);
            }
        }
        let key = (socket_id.to_string(), room_id.to_string());
        if let Some(socket_entry) = self.socket_rooms.get_mut(&key) {
            socket_entry.clients.remove(&client_id);
            if socket_entry.clients.is_empty() {
                self.socket_rooms.remove(&key);
            }
        }
    }

    /// Snapshots all live local `(room_id, client_id, socket_id)` claims for periodic TTL refresh.
    fn snapshot_live_claims(&self) -> Vec<(String, u64, String)> {
        let mut out = Vec::new();
        for (room_id, room_speakers) in &self.speakers {
            for (&client_id, socket_id) in room_speakers {
                out.push((room_id.clone(), client_id, socket_id.clone()));
            }
        }
        out
    }
}

/// Cross-replica Yjs awareness ownership store backed by shared Valkey / `CacheBackend`
/// with automatic local fallback when Valkey is unconfigured or transiently unavailable
/// (matching Node's `PostmortemAwarenessOwnershipStore`, #12109).
pub struct AwarenessOwnershipStore {
    local: Mutex<AwarenessOwnershipTracker>,
    cache: Option<Arc<dyn CacheBackend>>,
    key_prefix: String,
    ttl: Duration,
}

impl std::fmt::Debug for AwarenessOwnershipStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AwarenessOwnershipStore")
            .field("has_cache", &self.cache.is_some())
            .field("key_prefix", &self.key_prefix)
            .field("ttl", &self.ttl)
            .finish()
    }
}

impl Default for AwarenessOwnershipStore {
    fn default() -> Self {
        Self::new_local()
    }
}

enum RemoteClaimOutcome {
    Allowed,
    Denied,
    Unavailable,
}

impl AwarenessOwnershipStore {
    /// Creates an in-process ownership store (single-node without shared Valkey).
    pub fn new_local() -> Self {
        Self {
            local: Mutex::new(AwarenessOwnershipTracker::default()),
            cache: None,
            key_prefix: POSTMORTEM_AWARENESS_CLAIM_KEY_PREFIX.to_string(),
            ttl: Duration::from_millis(POSTMORTEM_AWARENESS_CLAIM_TTL_MS),
        }
    }

    /// Creates a cross-replica ownership store backed by `cache` (atomic Lua/Redis commands
    /// when `cache.as_valkey()` is present, generic `CacheBackend` otherwise).
    pub fn with_cache(cache: Arc<dyn CacheBackend>) -> Self {
        Self {
            local: Mutex::new(AwarenessOwnershipTracker::default()),
            cache: Some(cache),
            key_prefix: POSTMORTEM_AWARENESS_CLAIM_KEY_PREFIX.to_string(),
            ttl: Duration::from_millis(POSTMORTEM_AWARENESS_CLAIM_TTL_MS),
        }
    }

    /// Overrides the Valkey key prefix (for isolated multi-replica tests).
    #[must_use]
    pub fn with_key_prefix(mut self, prefix: impl Into<String>) -> Self {
        let prefix = prefix.into();
        if !prefix.trim().is_empty() {
            self.key_prefix = prefix;
        }
        self
    }

    /// Overrides the awareness claim TTL in Valkey.
    #[must_use]
    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        if !ttl.is_zero() {
            self.ttl = ttl;
        }
        self
    }

    /// Returns `true` when backed by a shared cache / Valkey across replicas.
    pub fn has_shared_cache(&self) -> bool {
        self.cache.is_some()
    }

    /// Returns the Valkey key for `(room_id, client_id)` with `{room_id}` cluster hash tag.
    pub fn claim_key(&self, room_id: &str, client_id: u64) -> String {
        format!("{}:{{{room_id}}}:{client_id}", self.key_prefix)
    }

    /// Returns the local socket owning `(room_id, client_id)` on this replica, if any.
    pub fn local_speaker(&self, room_id: &str, client_id: u64) -> Option<String> {
        self.local
            .lock()
            .local_speaker(room_id, client_id)
            .map(str::to_string)
    }

    /// Atomically claims, renews, or releases every entry in `entries` for `socket_id` in
    /// `room_id`, rejecting any `client_id` owned by another socket on this or any sibling replica.
    pub async fn claim(
        &self,
        room_id: &str,
        tenant_id: &str,
        incident_id: &str,
        socket_id: &str,
        entries: &[AwarenessEntry],
    ) -> Vec<AwarenessEntry> {
        if entries.is_empty() {
            return Vec::new();
        }
        let Some(ref cache) = self.cache else {
            return self
                .local
                .lock()
                .claim(room_id, tenant_id, incident_id, socket_id, entries);
        };

        // Fast local pre-filter: drop clients already owned by another local socket without
        // spending a Valkey round-trip.
        let candidates: Vec<AwarenessEntry> = {
            let local = self.local.lock();
            entries
                .iter()
                .filter(|entry| {
                    local
                        .local_speaker(room_id, entry.client_id)
                        .is_none_or(|owner| owner == socket_id)
                })
                .cloned()
                .collect()
        };
        if candidates.is_empty() {
            return Vec::new();
        }

        let mut kept = Vec::with_capacity(candidates.len());
        let mut fallback_entries = Vec::new();

        for entry in candidates {
            let key = self.claim_key(room_id, entry.client_id);
            let outcome = if let Some(valkey) = cache.as_valkey() {
                Self::claim_one_valkey(valkey, &key, socket_id, entry.state.is_none(), self.ttl)
                    .await
            } else {
                Self::claim_one_generic(
                    cache.as_ref(),
                    &key,
                    socket_id,
                    entry.state.is_none(),
                    self.ttl,
                )
                .await
            };
            match outcome {
                RemoteClaimOutcome::Allowed => {
                    let mut local = self.local.lock();
                    if entry.state.is_none() {
                        local.remove_local_claim_if_owned(room_id, entry.client_id, socket_id);
                    } else {
                        local.record_local_claim(
                            room_id,
                            tenant_id,
                            incident_id,
                            socket_id,
                            entry.client_id,
                            entry.clock,
                        );
                    }
                    kept.push(entry);
                }
                RemoteClaimOutcome::Denied => {
                    self.local.lock().remove_local_claim_if_owned(
                        room_id,
                        entry.client_id,
                        socket_id,
                    );
                }
                RemoteClaimOutcome::Unavailable => {
                    fallback_entries.push(entry);
                }
            }
        }

        if !fallback_entries.is_empty() {
            let local_kept = self.local.lock().claim(
                room_id,
                tenant_id,
                incident_id,
                socket_id,
                &fallback_entries,
            );
            kept.extend(local_kept);
        }

        kept
    }

    async fn claim_one_valkey(
        valkey: &ValkeyCacheBackend,
        key: &str,
        socket_id: &str,
        is_leaving: bool,
        ttl: Duration,
    ) -> RemoteClaimOutcome {
        if is_leaving {
            match valkey.delete_if_value(key, socket_id).await {
                Ok(true) => return RemoteClaimOutcome::Allowed,
                Ok(false) => match valkey.get(key).await {
                    Ok(None) => return RemoteClaimOutcome::Allowed,
                    Ok(Some(owner)) if owner == socket_id => {
                        let _ = valkey.delete_if_value(key, socket_id).await;
                        return RemoteClaimOutcome::Allowed;
                    }
                    Ok(Some(_other)) => return RemoteClaimOutcome::Denied,
                    Err(_) => return RemoteClaimOutcome::Unavailable,
                },
                Err(_) => return RemoteClaimOutcome::Unavailable,
            }
        }

        match valkey.set_if_absent(key, socket_id.to_string(), ttl).await {
            Ok(true) => RemoteClaimOutcome::Allowed,
            Ok(false) => {
                let lease = LockLease {
                    key: key.to_string(),
                    token: socket_id.to_string(),
                };
                match valkey.extend(&lease, ttl).await {
                    Ok(true) => RemoteClaimOutcome::Allowed,
                    Ok(false) => {
                        // Key may have expired between `set_if_absent` and `extend`; try once more.
                        match valkey.set_if_absent(key, socket_id.to_string(), ttl).await {
                            Ok(true) => RemoteClaimOutcome::Allowed,
                            Ok(false) => RemoteClaimOutcome::Denied,
                            Err(_) => RemoteClaimOutcome::Unavailable,
                        }
                    }
                    Err(_) => RemoteClaimOutcome::Unavailable,
                }
            }
            Err(_) => RemoteClaimOutcome::Unavailable,
        }
    }

    async fn claim_one_generic(
        cache: &dyn CacheBackend,
        key: &str,
        socket_id: &str,
        is_leaving: bool,
        ttl: Duration,
    ) -> RemoteClaimOutcome {
        match cache.get(key).await {
            Ok(Some(owner)) if owner != socket_id => RemoteClaimOutcome::Denied,
            Ok(existing) => {
                if is_leaving {
                    if existing.as_deref() == Some(socket_id) && cache.delete(key).await.is_err() {
                        return RemoteClaimOutcome::Unavailable;
                    }
                    RemoteClaimOutcome::Allowed
                } else if cache.set(key, socket_id.to_string(), ttl).await.is_ok() {
                    RemoteClaimOutcome::Allowed
                } else {
                    RemoteClaimOutcome::Unavailable
                }
            }
            Err(_) => RemoteClaimOutcome::Unavailable,
        }
    }

    /// Releases all awareness clients owned by `socket_id` in `room_id`, removing owner-matched
    /// claims from Valkey / shared cache as well.
    pub async fn release_room(
        &self,
        socket_id: &str,
        room_id: &str,
    ) -> Option<ReleasedRoomAwareness> {
        let released = self.local.lock().release_room(socket_id, room_id)?;
        if let Some(ref cache) = self.cache {
            Self::release_remote_room(
                cache.as_ref(),
                &self.key_prefix,
                room_id,
                socket_id,
                &released.clients,
            )
            .await;
        }
        Some(released)
    }

    /// Releases all awareness clients owned by `socket_id` across every postmortem room.
    pub async fn release_socket(&self, socket_id: &str) -> Vec<ReleasedRoomAwareness> {
        let released = self.local.lock().release_socket(socket_id);
        if let Some(ref cache) = self.cache {
            Self::release_remote_batch(cache.as_ref(), &self.key_prefix, socket_id, &released)
                .await;
        }
        released
    }

    /// Synchronously clears local awareness claims for `socket_id` (used from sync disconnect /
    /// eviction paths) and dispatches owner-checked Valkey deletions on the active Tokio runtime.
    pub fn release_socket_sync(&self, socket_id: &str) -> Vec<ReleasedRoomAwareness> {
        let released = self.local.lock().release_socket(socket_id);
        if let (Some(ref cache), false) = (&self.cache, released.is_empty()) {
            let cache = Arc::clone(cache);
            let prefix = self.key_prefix.clone();
            let sid = socket_id.to_string();
            let items = released.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    Self::release_remote_batch(cache.as_ref(), &prefix, &sid, &items).await;
                });
            }
        }
        released
    }

    /// Releases all awareness clients owned by `socket_id` in rooms belonging to `project_id`.
    pub async fn release_project(
        &self,
        socket_id: &str,
        project_id: &str,
    ) -> Vec<ReleasedRoomAwareness> {
        let released = self.local.lock().release_project(socket_id, project_id);
        if let Some(ref cache) = self.cache {
            Self::release_remote_batch(cache.as_ref(), &self.key_prefix, socket_id, &released)
                .await;
        }
        released
    }

    /// Renews TTLs in Valkey / shared cache for all live local awareness claims on this replica
    /// and re-establishes claims that expired after a Valkey restart unless another socket now
    /// owns them (matching `PostmortemAwarenessOwnershipStore.refresh`, #12109).
    pub async fn refresh_live_claims(&self) {
        let Some(ref cache) = self.cache else {
            return;
        };
        let claims = self.local.lock().snapshot_live_claims();
        for (room_id, client_id, socket_id) in claims {
            let key = self.claim_key(&room_id, client_id);
            if let Some(valkey) = cache.as_valkey() {
                let lease = LockLease {
                    key: key.clone(),
                    token: socket_id.clone(),
                };
                match valkey.extend(&lease, self.ttl).await {
                    Ok(true) => {}
                    Ok(false) => match valkey
                        .set_if_absent(&key, socket_id.clone(), self.ttl)
                        .await
                    {
                        Ok(true) | Err(_) => {}
                        Ok(false) => {
                            self.local
                                .lock()
                                .remove_local_claim_if_owned(&room_id, client_id, &socket_id);
                        }
                    },
                    Err(_) => {}
                }
            } else if let Ok(existing) = cache.get(&key).await {
                if let Some(owner) = existing {
                    if owner != socket_id {
                        self.local
                            .lock()
                            .remove_local_claim_if_owned(&room_id, client_id, &socket_id);
                        continue;
                    }
                }
                let _ = cache.set(&key, socket_id, self.ttl).await;
            }
        }
    }

    async fn release_remote_batch(
        cache: &dyn CacheBackend,
        key_prefix: &str,
        socket_id: &str,
        released: &[ReleasedRoomAwareness],
    ) {
        for item in released {
            let room_id = postmortem_document_room_id(&item.tenant_id, &item.incident_id);
            Self::release_remote_room(cache, key_prefix, &room_id, socket_id, &item.clients).await;
        }
    }

    async fn release_remote_room(
        cache: &dyn CacheBackend,
        key_prefix: &str,
        room_id: &str,
        socket_id: &str,
        clients: &[(u64, u64)],
    ) {
        for &(client_id, _) in clients {
            let key = format!("{key_prefix}:{{{room_id}}}:{client_id}");
            if let Some(valkey) = cache.as_valkey() {
                let _ = valkey.delete_if_value(&key, socket_id).await;
            } else if let Ok(Some(owner)) = cache.get(&key).await {
                if owner == socket_id {
                    let _ = cache.delete(&key).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn awareness_roundtrip_person_stamping_and_left_encoding_match_node() {
        let mut state = Map::new();
        state.insert(
            "user".to_string(),
            json!({ "id": "spoofed-id", "name": "Spoofed Admin", "color": "#000000" }),
        );
        state.insert("cursor".to_string(), json!({ "anchor": 12, "head": 15 }));
        let raw = write_awareness_update(&[AwarenessEntry {
            client_id: 42_000,
            clock: 7,
            state: Some(state),
        }]);
        let decoded = read_awareness_update(&raw).unwrap_or_default();
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].client_id, 42_000);
        assert_eq!(decoded[0].clock, 7);

        let person =
            AwarenessPerson::from_user_id("11111111-1111-4111-8111-111111111111", Some("Alice"));
        assert_eq!(person.id, "11111111-1111-4111-8111-111111111111");
        assert_eq!(person.name, "Alice");
        assert!(DISTINCT_COLORS.contains(&person.color.as_str()));

        let stamped = with_awareness_person(&decoded, &person);
        let re_encoded = write_awareness_update(&stamped);
        let re_decoded = read_awareness_update(&re_encoded).unwrap_or_default();
        let user_obj = re_decoded[0]
            .state
            .as_ref()
            .and_then(|s| s.get("user"))
            .cloned()
            .unwrap_or(Value::Null);
        assert_eq!(
            user_obj,
            json!({ "id": person.id, "name": "Alice", "color": person.color })
        );
        assert_eq!(
            re_decoded[0].state.as_ref().and_then(|s| s.get("cursor")),
            Some(&json!({ "anchor": 12, "head": 15 }))
        );

        let left_bytes = write_awareness_left(&[(42_000, 7)]);
        let left_decoded = read_awareness_update(&left_bytes).unwrap_or_default();
        assert_eq!(left_decoded.len(), 1);
        assert_eq!(left_decoded[0].client_id, 42_000);
        assert_eq!(left_decoded[0].clock, 8);
        assert!(left_decoded[0].state.is_none());
    }

    #[test]
    fn awareness_decoder_rejects_malformed_or_oversized_payloads() {
        assert!(read_awareness_update(&[]).is_none());
        // Trailing byte after valid empty (0-client) update
        assert!(read_awareness_update(&[0, 0]).is_none());
        // Valid 0-client update
        assert_eq!(read_awareness_update(&[0]), Some(Vec::new()));
        // > 16 clients rejected
        assert!(read_awareness_update(&[17]).is_none());
        // Non-object JSON state rejected (array)
        let mut bad = Vec::new();
        write_var_uint(&mut bad, 1);
        write_var_uint(&mut bad, 10);
        write_var_uint(&mut bad, 1);
        write_var_string(&mut bad, "[1,2,3]");
        assert!(read_awareness_update(&bad).is_none());
    }

    #[test]
    fn awareness_ownership_blocks_spoofing_and_releases_on_leave_or_disconnect() {
        let mut tracker = AwarenessOwnershipTracker::default();
        let room = "proj-PostmortemDocument-inc";
        let active = AwarenessEntry {
            client_id: 99,
            clock: 3,
            state: Some(Map::new()),
        };

        // Socket A claims client 99.
        let kept_a = tracker.claim(room, "proj", "inc", "sock-a", std::slice::from_ref(&active));
        assert_eq!(kept_a.len(), 1);

        // Socket B trying to update or remove client 99 is dropped!
        let spoof_move = tracker.claim(room, "proj", "inc", "sock-b", &[active]);
        assert!(spoof_move.is_empty());
        let spoof_leave = tracker.claim(
            room,
            "proj",
            "inc",
            "sock-b",
            &[AwarenessEntry {
                client_id: 99,
                clock: 4,
                state: None,
            }],
        );
        assert!(spoof_leave.is_empty());

        // Socket A disconnects -> client 99 released with clock 3; Socket B can now claim it.
        let released = tracker.release_socket("sock-a");
        assert_eq!(
            released,
            vec![ReleasedRoomAwareness {
                tenant_id: "proj".to_string(),
                incident_id: "inc".to_string(),
                clients: vec![(99, 3)],
            }]
        );
        let claimed_by_b = tracker.claim(
            room,
            "proj",
            "inc",
            "sock-b",
            &[AwarenessEntry {
                client_id: 99,
                clock: 1,
                state: Some(Map::new()),
            }],
        );
        assert_eq!(claimed_by_b.len(), 1);
    }
}
