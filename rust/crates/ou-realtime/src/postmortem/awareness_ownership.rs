//! Who speaks for each cursor of a collaborative postmortem, as every replica knows it
//! (Node's `PostmortemAwarenessOwnership.ts`, #12109, #16837).
//!
//! A page's awareness updates name the Yjs clients it speaks for. Valkey keeps the socket that
//! speaks for each client of a room, so a page connected to one replica can neither move nor
//! take away the cursor of a page connected to another:
//!
//! - a claim asks about every entry of an update in one script: a client nobody speaks for is
//!   taken, one the socket speaks for is renewed, or given up when the entry says it left, and
//!   one another socket speaks for is refused;
//! - as a socket leaves a room or goes away, a script deletes the claims that still name it: one
//!   that runs late never takes the claim of whoever spoke for the client next;
//! - each claim expires unless it is renewed, by the page's updates and by
//!   [`AwarenessOwnershipStore::refresh`] while its socket is connected: a replica that crashed
//!   leaves none behind for longer than [`CLAIM_TTL`];
//! - without Valkey, and while it does not answer, a replica goes by what its own sockets speak
//!   for: cursors go on moving, and the next refresh puts its claims in Valkey.

use super::awareness::{
    AwarenessEntry, AwarenessOwnershipTracker, ReleasedRoomAwareness,
    MAX_AWARENESS_CLIENTS_PER_SOCKET_PER_ROOM,
};
use crate::rooms::postmortem_document_room_id;
use fred::interfaces::{ClientLike as _, LuaInterface as _};
use fred::prelude::{Client, FromValue};
use ou_cache::CacheBackend;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// What every claim's key begins with (`POSTMORTEM_AWARENESS_CLAIM_KEY_PREFIX`).
const CLAIM_KEY_PREFIX: &str = "oneuptime:realtime:postmortem:awareness-claim";

/// How long a claim lasts without a cursor update or a refresh: long enough for a tab in the
/// background and a short break of Valkey's, short enough that a replica that crashed leaves
/// none behind for long (`POSTMORTEM_AWARENESS_CLAIM_TTL_MS`).
const CLAIM_TTL: Duration = Duration::from_secs(60);

/// How many times a claim is refreshed before it would expire
/// (`POSTMORTEM_AWARENESS_CLAIM_REFRESH_INTERVAL_MS` is a third of the claim's time).
const REFRESHES_PER_TTL: u32 = 3;

/// The most keys one script is given (`MAX_AWARENESS_CLAIM_KEYS_PER_SCRIPT`).
const MAX_CLAIM_KEYS_PER_SCRIPT: usize = 200;

/// The longest a page's cursor waits for Valkey: the replica decides alone after it.
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(2);

/// Claims, renews or gives up each entry of an update (`CLAIM_AWARENESS_CLIENTS_SCRIPT`).
///
/// `KEYS` are the entries' claims; `ARGV` the socket, how long a claim lasts in milliseconds, and
/// for each entry `1` when it says its client left. Answers for each entry `1`, or `0` when
/// another socket speaks for its client.
const CLAIM_SCRIPT: &str = r"
local socketId = ARGV[1]
local ttlMs = tonumber(ARGV[2])
local results = {}
for i = 1, #KEYS do
  local key = KEYS[i]
  local isLeaving = ARGV[2 + i]
  local speaker = redis.call('GET', key)
  if speaker ~= false and speaker ~= socketId then
    results[i] = 0
  elseif isLeaving == '1' then
    if speaker == socketId then
      redis.call('DEL', key)
    end
    results[i] = 1
  else
    redis.call('SET', key, socketId, 'PX', ttlMs)
    results[i] = 1
  end
end
return results
";

/// Deletes the claims `KEYS` that still name the socket `ARGV[1]`, and answers how many did
/// (`RELEASE_AWARENESS_CLIENTS_SCRIPT`).
const RELEASE_SCRIPT: &str = r"
local socketId = ARGV[1]
local released = 0
for i = 1, #KEYS do
  if redis.call('GET', KEYS[i]) == socketId then
    redis.call('DEL', KEYS[i])
    released = released + 1
  end
end
return released
";

/// Renews the claims `KEYS` for `ARGV[1]` milliseconds, each for the socket in `ARGV[1 + i]`, and
/// makes again those that are gone, after a restart of Valkey's say. Answers the numbers, counted
/// from one, of those another socket holds, which it leaves alone
/// (`REFRESH_AWARENESS_CLIENTS_SCRIPT`).
const REFRESH_SCRIPT: &str = r"
local ttlMs = tonumber(ARGV[1])
local lost = {}
for i = 1, #KEYS do
  local expectedSocketId = ARGV[1 + i]
  local current = redis.call('GET', KEYS[i])
  if current == expectedSocketId then
    redis.call('PEXPIRE', KEYS[i], ttlMs)
  elseif current == false then
    redis.call('SET', KEYS[i], expectedSocketId, 'PX', ttlMs)
  else
    lost[#lost + 1] = i
  end
end
return lost
";

/// What this replica knows of the claims.
#[derive(Debug, Default)]
struct LocalClaims {
    /// The clients its own sockets speak for.
    speakers: AwarenessOwnershipTracker,
    /// The claims Valkey is being asked about, with how many ask: a refresh leaves them alone.
    asked: HashMap<String, usize>,
    /// Distinct new clients currently being claimed per `(socket_id, room_id)`, so concurrent
    /// awareness frames from one socket cannot exceed [`MAX_AWARENESS_CLIENTS_PER_SOCKET_PER_ROOM`].
    claiming: HashMap<(String, String), HashMap<u64, usize>>,
}

/// The claims a page's update asks Valkey about, until it is answered or given up.
struct AskedClaims<'a> {
    local: &'a Mutex<LocalClaims>,
    keys: Vec<String>,
    socket_room: (String, String),
    claimed_ids: Vec<u64>,
}

impl Drop for AskedClaims<'_> {
    fn drop(&mut self) {
        let mut local = self.local.lock();
        for key in &self.keys {
            if let Some(asking) = local.asked.get_mut(key) {
                *asking -= 1;
                if *asking == 0 {
                    local.asked.remove(key);
                }
            }
        }
        if !self.claimed_ids.is_empty() {
            if let Some(in_flight) = local.claiming.get_mut(&self.socket_room) {
                for client_id in &self.claimed_ids {
                    if let Some(count) = in_flight.get_mut(client_id) {
                        *count -= 1;
                        if *count == 0 {
                            in_flight.remove(client_id);
                        }
                    }
                }
                if in_flight.is_empty() {
                    local.claiming.remove(&self.socket_room);
                }
            }
        }
    }
}

/// Who speaks for each cursor of the postmortems open on this replica, agreed with the others
/// through Valkey (`PostmortemAwarenessOwnershipStore`).
#[derive(Debug)]
pub struct AwarenessOwnershipStore {
    local: Mutex<LocalClaims>,
    valkey: Option<Client>,
    key_prefix: String,
    ttl: Duration,
}

impl AwarenessOwnershipStore {
    /// The claims of a server that shares `cache` with the others when it is Valkey, and of a
    /// server on its own otherwise.
    pub fn new(cache: Option<&dyn CacheBackend>) -> Self {
        Self {
            local: Mutex::new(LocalClaims::default()),
            valkey: cache
                .and_then(CacheBackend::as_valkey)
                .map(|valkey| valkey.client().clone()),
            key_prefix: CLAIM_KEY_PREFIX.to_string(),
            ttl: CLAIM_TTL,
        }
    }

    /// Under keys of its own: a test's.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_key_prefix(mut self, prefix: &str) -> Self {
        self.key_prefix = prefix.to_string();
        self
    }

    /// With claims that last `ttl`: a test's.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    /// How often [`Self::refresh`] is to run.
    pub(crate) fn refresh_interval(&self) -> Duration {
        (self.ttl / REFRESHES_PER_TTL).max(Duration::from_millis(1))
    }

    /// The key of the claim on `client_id` in `room_id`. The room is its hash tag, so the claims
    /// a script is given are in one slot of a Valkey cluster.
    fn claim_key(&self, room_id: &str, client_id: u64) -> String {
        format!("{}:{{{room_id}}}:{client_id}", self.key_prefix)
    }

    /// Valkey, while it is connected.
    fn connected(&self) -> Option<&Client> {
        self.valkey.as_ref().filter(|client| client.is_connected())
    }

    fn ttl_ms(&self) -> String {
        self.ttl.as_millis().to_string()
    }

    /// The `entries` that `socket_id` may speak for in `room_id`, claimed: those whose client no
    /// other page speaks for, on any replica.
    pub async fn claim(
        &self,
        room_id: &str,
        tenant_id: &str,
        incident_id: &str,
        socket_id: &str,
        entries: &[AwarenessEntry],
    ) -> Vec<AwarenessEntry> {
        let claim_here = |entries: &[AwarenessEntry]| {
            self.local
                .lock()
                .speakers
                .claim(room_id, tenant_id, incident_id, socket_id, entries)
        };
        let Some(valkey) = self.connected() else {
            return claim_here(entries);
        };

        // A client another page of this replica speaks for, or a new client beyond this socket's
        // per-room cap, is refused locally without touching Valkey.
        let (candidates, asked) = {
            let mut local = self.local.lock();
            let socket_room = (socket_id.to_string(), room_id.to_string());
            let mut projected: HashSet<u64> = local
                .speakers
                .owned_clients(socket_id, room_id)
                .into_iter()
                .collect();
            if let Some(in_flight) = local.claiming.get(&socket_room) {
                projected.extend(in_flight.keys().copied());
            }
            let mut candidates = Vec::with_capacity(entries.len());
            let mut newly_claimed = Vec::new();
            for entry in entries {
                if local
                    .speakers
                    .speaker(room_id, entry.client_id)
                    .is_some_and(|speaker| speaker != socket_id)
                {
                    continue;
                }
                if entry.state.is_none() {
                    if local.speakers.speaker(room_id, entry.client_id) == Some(socket_id)
                        && !local
                            .claiming
                            .get(&socket_room)
                            .is_some_and(|in_flight| in_flight.contains_key(&entry.client_id))
                    {
                        projected.remove(&entry.client_id);
                    }
                    candidates.push(entry.clone());
                } else if projected.contains(&entry.client_id) {
                    candidates.push(entry.clone());
                } else if projected.len() < MAX_AWARENESS_CLIENTS_PER_SOCKET_PER_ROOM {
                    projected.insert(entry.client_id);
                    newly_claimed.push(entry.client_id);
                    candidates.push(entry.clone());
                }
            }
            let keys: Vec<String> = candidates
                .iter()
                .map(|entry| self.claim_key(room_id, entry.client_id))
                .collect();
            for key in &keys {
                *local.asked.entry(key.clone()).or_default() += 1;
            }
            if !newly_claimed.is_empty() {
                let in_flight = local.claiming.entry(socket_room.clone()).or_default();
                for &client_id in &newly_claimed {
                    *in_flight.entry(client_id).or_default() += 1;
                }
            }
            (
                candidates,
                AskedClaims {
                    local: &self.local,
                    keys,
                    socket_room,
                    claimed_ids: newly_claimed,
                },
            )
        };
        if candidates.is_empty() {
            return Vec::new();
        }

        let mut args = vec![socket_id.to_string(), self.ttl_ms()];
        args.extend(candidates.iter().map(|entry| {
            let is_leaving = entry.state.is_none();
            if is_leaving { "1" } else { "0" }.to_string()
        }));
        let answers: Result<Vec<i64>, String> =
            run_script(valkey, CLAIM_SCRIPT, asked.keys.clone(), args).await;
        match answers {
            Ok(answers) if answers.len() == candidates.len() => {
                let (allowed, refused): (Vec<_>, Vec<_>) = candidates
                    .into_iter()
                    .zip(answers)
                    .partition(|(_, answer)| *answer == 1);
                {
                    let mut local = self.local.lock();
                    for (entry, _) in &refused {
                        local.speakers.forget(room_id, entry.client_id, socket_id);
                    }
                }
                let allowed: Vec<AwarenessEntry> =
                    allowed.into_iter().map(|(entry, _)| entry).collect();
                claim_here(&allowed)
            }
            Ok(answers) => {
                tracing::warn!(
                    asked = candidates.len(),
                    answered = answers.len(),
                    "Valkey answered a claim on postmortem cursors with another number of answers: this server decides alone"
                );
                claim_here(&candidates)
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    "Valkey did not take a claim on postmortem cursors: this server decides alone"
                );
                claim_here(&candidates)
            }
        }
    }

    /// Lets go of every client `socket_id` speaks for in `room_id`, saying which.
    pub fn release_room(&self, socket_id: &str, room_id: &str) -> Option<ReleasedRoomAwareness> {
        let released = self.local.lock().speakers.release_room(socket_id, room_id);
        self.release_in_valkey(socket_id, released.as_slice());
        released
    }

    /// Lets go of every client `socket_id` speaks for, in every room, saying which.
    pub fn release_socket(&self, socket_id: &str) -> Vec<ReleasedRoomAwareness> {
        let released = self.local.lock().speakers.release_socket(socket_id);
        self.release_in_valkey(socket_id, &released);
        released
    }

    /// Lets go of every client `socket_id` speaks for in the rooms of `project_id`, saying which.
    pub fn release_project(&self, socket_id: &str, project_id: &str) -> Vec<ReleasedRoomAwareness> {
        let released = self
            .local
            .lock()
            .speakers
            .release_project(socket_id, project_id);
        self.release_in_valkey(socket_id, &released);
        released
    }

    /// Deletes the claims of `released` that still name `socket_id` from Valkey, in a task of its
    /// own: a socket that goes away waits for nothing. One that cannot be deleted now expires.
    fn release_in_valkey(&self, socket_id: &str, released: &[ReleasedRoomAwareness]) {
        let batches: Vec<Vec<String>> = released
            .iter()
            .flat_map(|room| {
                let room_id = postmortem_document_room_id(&room.tenant_id, &room.incident_id);
                room.clients
                    .chunks(MAX_CLAIM_KEYS_PER_SCRIPT)
                    .map(|clients| {
                        clients
                            .iter()
                            .map(|(client_id, _)| self.claim_key(&room_id, *client_id))
                            .collect()
                    })
                    .collect::<Vec<Vec<String>>>()
            })
            .collect();
        let (Some(valkey), false) = (self.connected(), batches.is_empty()) else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let valkey = valkey.clone();
        let socket_id = socket_id.to_string();
        runtime.spawn(async move {
            for keys in batches {
                let released: Result<i64, String> =
                    run_script(&valkey, RELEASE_SCRIPT, keys, vec![socket_id.clone()]).await;
                if let Err(error) = released {
                    tracing::warn!(
                        %error,
                        "Valkey did not let go of a page's postmortem cursors: they expire"
                    );
                    return;
                }
            }
        });
    }

    /// Renews the claims of the pages connected here, makes again those Valkey lost, and forgets
    /// those another replica's page holds by now. Without Valkey there is nothing to renew.
    pub async fn refresh(&self) {
        let Some(valkey) = self.connected() else {
            return;
        };
        let rooms = self.local.lock().speakers.rooms();
        for room_id in rooms {
            let clients = self.local.lock().speakers.clients_in(&room_id);
            for clients in clients.chunks(MAX_CLAIM_KEYS_PER_SCRIPT) {
                // Read again right before the script: a page may have gone since.
                let held: Vec<(u64, String, String)> = {
                    let local = self.local.lock();
                    clients
                        .iter()
                        .filter_map(|client_id| {
                            let speaker = local.speakers.speaker(&room_id, *client_id)?;
                            let key = self.claim_key(&room_id, *client_id);
                            (!local.asked.contains_key(&key))
                                .then(|| (*client_id, key, speaker.to_string()))
                        })
                        .collect()
                };
                if held.is_empty() {
                    continue;
                }
                let keys = held.iter().map(|(_, key, _)| key.clone()).collect();
                let mut args = vec![self.ttl_ms()];
                args.extend(held.iter().map(|(_, _, speaker)| speaker.clone()));
                let lost: Vec<i64> = match run_script(valkey, REFRESH_SCRIPT, keys, args).await {
                    Ok(lost) => lost,
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            "Valkey did not renew the claims on postmortem cursors: they are renewed with the next refresh"
                        );
                        return;
                    }
                };
                let mut local = self.local.lock();
                for number in lost {
                    let claim = usize::try_from(number)
                        .ok()
                        .and_then(|number| held.get(number.checked_sub(1)?));
                    if let Some((client_id, key, speaker)) = claim {
                        if !local.asked.contains_key(key) {
                            local.speakers.forget(&room_id, *client_id, speaker);
                        }
                    }
                }
            }
        }
    }
}

/// Runs `script` in Valkey, for at most [`SCRIPT_TIMEOUT`].
async fn run_script<R: FromValue + Send>(
    valkey: &Client,
    script: &'static str,
    keys: Vec<String>,
    args: Vec<String>,
) -> Result<R, String> {
    match tokio::time::timeout(SCRIPT_TIMEOUT, valkey.eval(script, keys, args)).await {
        Ok(answer) => answer.map_err(|error| error.to_string()),
        Err(_) => Err(format!(
            "no answer within {} seconds",
            SCRIPT_TIMEOUT.as_secs()
        )),
    }
}
