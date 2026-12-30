//! Yjs awareness decoding, server-side identity stamping, leave encoding, and
//! per-room client-ID ownership tracking for collaborative postmortems
//! (Node's `PostmortemAwareness.ts`, `PostmortemAwarenessOwnership.ts`, and
//! `DistinctColor.ts`, #12071, #12109).

use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// Maximum awareness clients allowed in a single update (`MAX_AWARENESS_CLIENTS_PER_UPDATE`).
pub const MAX_AWARENESS_CLIENTS_PER_UPDATE: usize = 16;

/// Maximum distinct awareness clients a single socket may hold in one postmortem room.
pub const MAX_AWARENESS_CLIENTS_PER_SOCKET_PER_ROOM: usize = 16;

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
                if !socket_entry.clients.contains_key(&entry.client_id)
                    && socket_entry.clients.len() >= MAX_AWARENESS_CLIENTS_PER_SOCKET_PER_ROOM
                {
                    continue;
                }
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

    /// The socket of this replica that speaks for `client_id` in `room_id`, if any.
    pub(super) fn speaker(&self, room_id: &str, client_id: u64) -> Option<&str> {
        self.speakers
            .get(room_id)
            .and_then(|room| room.get(&client_id))
            .map(String::as_str)
    }

    /// Forgets that `socket_id` speaks for `client_id` in `room_id`: nothing, when it does not.
    pub(super) fn forget(&mut self, room_id: &str, client_id: u64, socket_id: &str) {
        if self.speaker(room_id, client_id) != Some(socket_id) {
            return;
        }
        if let Some(room_speakers) = self.speakers.get_mut(room_id) {
            room_speakers.remove(&client_id);
            if room_speakers.is_empty() {
                self.speakers.remove(room_id);
            }
        }
        let key = (socket_id.to_string(), room_id.to_string());
        if let Some(claims) = self.socket_rooms.get_mut(&key) {
            claims.clients.remove(&client_id);
            if claims.clients.is_empty() {
                self.socket_rooms.remove(&key);
            }
        }
    }

    /// The client IDs `socket_id` currently speaks for in `room_id`.
    pub(super) fn owned_clients(&self, socket_id: &str, room_id: &str) -> Vec<u64> {
        self.socket_rooms
            .get(&(socket_id.to_string(), room_id.to_string()))
            .map(|claims| claims.clients.keys().copied().collect())
            .unwrap_or_default()
    }

    /// The rooms with a cursor of this replica's in them.
    pub(super) fn rooms(&self) -> Vec<String> {
        self.speakers.keys().cloned().collect()
    }

    /// The clients the sockets of this replica speak for in `room_id`.
    pub(super) fn clients_in(&self, room_id: &str) -> Vec<u64> {
        self.speakers
            .get(room_id)
            .map(|room| room.keys().copied().collect())
            .unwrap_or_default()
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

    #[test]
    fn awareness_ownership_caps_distinct_clients_per_socket_and_room() {
        let mut tracker = AwarenessOwnershipTracker::default();
        let room_a = "proj-PostmortemDocument-inc-a";
        let room_b = "proj-PostmortemDocument-inc-b";
        let active = |client_id: u64, clock: u64| AwarenessEntry {
            client_id,
            clock,
            state: Some(Map::new()),
        };
        let cap = MAX_AWARENESS_CLIENTS_PER_SOCKET_PER_ROOM as u64;

        // Fill sock-a up to the per-socket cap across multiple batches.
        let batch_1: Vec<AwarenessEntry> = (1..=8).map(|id| active(id, 1)).collect();
        let batch_2: Vec<AwarenessEntry> = (9..=cap).map(|id| active(id, 1)).collect();
        assert_eq!(
            tracker
                .claim(room_a, "proj", "inc-a", "sock-a", &batch_1)
                .len(),
            8
        );
        assert_eq!(
            tracker
                .claim(room_a, "proj", "inc-a", "sock-a", &batch_2)
                .len(),
            (cap - 8) as usize
        );

        // Additional new client IDs on sock-a in room_a are dropped, while updates to already-owned
        // client IDs still succeed.
        let overflow_and_update = vec![active(cap + 1, 1), active(1, 5), active(cap + 2, 1)];
        let kept = tracker.claim(room_a, "proj", "inc-a", "sock-a", &overflow_and_update);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].client_id, 1);
        assert_eq!(kept[0].clock, 5);

        // Dropped client IDs remain free for another socket in the same room.
        let claimed_by_b = tracker.claim(room_a, "proj", "inc-a", "sock-b", &[active(cap + 1, 1)]);
        assert_eq!(claimed_by_b.len(), 1);

        // sock-a has an independent cap in another postmortem room.
        let other_room = tracker.claim(room_b, "proj", "inc-b", "sock-a", &[active(cap + 10, 1)]);
        assert_eq!(other_room.len(), 1);

        // Leaving an owned client frees one slot, allowing one new claim and dropping the next.
        let leave_and_claim = vec![
            AwarenessEntry {
                client_id: 2,
                clock: 2,
                state: None,
            },
            active(cap + 3, 1),
            active(cap + 4, 1),
        ];
        let kept = tracker.claim(room_a, "proj", "inc-a", "sock-a", &leave_and_claim);
        let kept_ids: Vec<u64> = kept.iter().map(|entry| entry.client_id).collect();
        assert_eq!(kept_ids, vec![2, cap + 3]);

        // Release returns at most the cap in room_a.
        let released = tracker.release_room("sock-a", room_a);
        let released_count = released.map_or(0, |r| r.clients.len());
        assert_eq!(released_count, MAX_AWARENESS_CLIENTS_PER_SOCKET_PER_ROOM);
    }
}
