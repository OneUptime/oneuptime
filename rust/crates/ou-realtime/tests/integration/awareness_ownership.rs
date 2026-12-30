//! Which page speaks for each cursor of a collaborative postmortem, agreed on between replicas
//! through Valkey (#16837), as Node's `PostmortemAwarenessOwnershipValkey.test.ts` asks of it:
//! each replica below has a connection to Valkey of its own.

use crate::postmortem_realtime_flow::{
    connect_and_handshake, join_postmortem, recv_socket_packet, send_event, spawn_server,
    LocalPubSub, TestResult, TokenAuthProvider, WsStream, ALICE, BOB, TENANT,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use fred::interfaces::{ClientLike as _, KeysInterface as _};
use futures::StreamExt as _;
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_realtime::*;
use serde_json::{json, Map};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use uuid::Uuid;

/// What a page says of a cursor of its own.
fn here(client_id: u64) -> AwarenessEntry {
    AwarenessEntry {
        client_id,
        clock: 1,
        state: Some(Map::new()),
    }
}

/// What a page says of a cursor that is gone.
fn gone(client_id: u64) -> AwarenessEntry {
    AwarenessEntry {
        client_id,
        clock: 2,
        state: None,
    }
}

/// A connection to Valkey, as each replica has one; `None` where the tests run without it.
async fn connection() -> Result<Option<Arc<ValkeyCacheBackend>>, Box<dyn std::error::Error>> {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(None);
    };
    Ok(Some(Arc::new(ValkeyCacheBackend::connect(&url).await?)))
}

/// A postmortem open on several replicas, its claims under keys no other test has.
struct Postmortem {
    incident_id: String,
    room_id: String,
    key_prefix: String,
}

impl Postmortem {
    fn new() -> Self {
        let incident_id = Uuid::new_v4().to_string();
        Self {
            room_id: postmortem_document_room_id(TENANT, &incident_id),
            incident_id,
            key_prefix: format!("test:awareness:{}", Uuid::new_v4().simple()),
        }
    }

    /// The claims as a replica connected through `valkey` keeps them.
    fn replica(&self, valkey: &ValkeyCacheBackend) -> AwarenessOwnershipStore {
        AwarenessOwnershipStore::new(Some(valkey)).with_key_prefix(&self.key_prefix)
    }

    /// Node's key of a claim.
    fn key(&self, client_id: u64) -> String {
        format!("{}:{{{}}}:{client_id}", self.key_prefix, self.room_id)
    }

    /// The cursors of `entries` that `socket_id` may speak for on `replica`.
    async fn claim(
        &self,
        replica: &AwarenessOwnershipStore,
        socket_id: &str,
        entries: &[AwarenessEntry],
    ) -> Vec<u64> {
        let kept = replica
            .claim(&self.room_id, TENANT, &self.incident_id, socket_id, entries)
            .await;
        kept.into_iter().map(|entry| entry.client_id).collect()
    }

    /// Waits until Valkey says `socket_id` speaks for `client_id`, or that nobody does.
    async fn wait_for_owner(
        &self,
        valkey: &ValkeyCacheBackend,
        client_id: u64,
        socket_id: Option<&str>,
    ) -> TestResult {
        let key = self.key(client_id);
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let owner = valkey.get(&key).await?;
            if owner.as_deref() == socket_id {
                return Ok(());
            }
            if Instant::now() > until {
                return Err(format!("{key} is {owner:?}, not {socket_id:?}").into());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

fn released_clients(released: &[ReleasedRoomAwareness]) -> Vec<u64> {
    let mut clients: Vec<u64> = released
        .iter()
        .flat_map(|room| room.clients.iter().map(|(client_id, _)| *client_id))
        .collect();
    clients.sort_unstable();
    clients
}

#[tokio::test]
async fn without_valkey_a_replica_goes_by_its_own_pages() -> TestResult {
    let postmortem = Postmortem::new();
    let replica = AwarenessOwnershipStore::new(None);

    assert_eq!(
        postmortem
            .claim(&replica, "page-a", &[here(1), here(2)])
            .await,
        [1, 2]
    );
    // Neither moved nor taken away by another page; a cursor of its own is.
    assert_eq!(
        postmortem
            .claim(&replica, "page-b", &[here(1), gone(2), here(3)])
            .await,
        [3]
    );
    // A page that says its cursor left gives it up.
    assert_eq!(postmortem.claim(&replica, "page-a", &[gone(1)]).await, [1]);
    assert_eq!(postmortem.claim(&replica, "page-b", &[here(1)]).await, [1]);

    // Nothing to renew, and nothing lost by asking.
    replica.refresh().await;
    assert_eq!(released_clients(&replica.release_socket("page-a")), [2]);
    assert_eq!(released_clients(&replica.release_socket("page-b")), [1, 3]);
    assert!(replica.release_socket("page-b").is_empty());
    Ok(())
}

#[tokio::test]
async fn a_cursor_of_one_replicas_page_is_refused_to_another_replicas_page() -> TestResult {
    let (Some(valkey_a), Some(valkey_b)) = (connection().await?, connection().await?) else {
        return Ok(());
    };
    let postmortem = Postmortem::new();
    let replica_a = postmortem.replica(&valkey_a);
    let replica_b = postmortem.replica(&valkey_b);

    assert_eq!(
        postmortem
            .claim(&replica_a, "page-a", &[here(1), here(2)])
            .await,
        [1, 2]
    );
    assert_eq!(
        valkey_b.get(&postmortem.key(1)).await?.as_deref(),
        Some("page-a")
    );
    // One update of several cursors keeps those nobody speaks for.
    assert_eq!(
        postmortem
            .claim(&replica_b, "page-b", &[here(1), here(3), gone(2)])
            .await,
        [3]
    );
    assert_eq!(released_clients(&replica_b.release_socket("page-b")), [3]);

    // Given up by the page that speaks for it, as its editor closes: free on every replica.
    assert_eq!(
        postmortem.claim(&replica_a, "page-a", &[gone(1)]).await,
        [1]
    );
    assert_eq!(valkey_b.get(&postmortem.key(1)).await?, None);
    assert_eq!(
        postmortem.claim(&replica_b, "page-b", &[here(1)]).await,
        [1]
    );
    assert_eq!(
        postmortem.claim(&replica_a, "page-a", &[here(1)]).await,
        Vec::<u64>::new()
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_two_pages_claiming_a_cursor_at_once_one_speaks_for_it() -> TestResult {
    let (Some(valkey_a), Some(valkey_b)) = (connection().await?, connection().await?) else {
        return Ok(());
    };
    let postmortem = Postmortem::new();
    let replica_a = postmortem.replica(&valkey_a);
    let replica_b = postmortem.replica(&valkey_b);

    let cap = MAX_AWARENESS_CLIENTS_PER_SOCKET_PER_ROOM as u64;
    let mut of_a = 0usize;
    let mut of_b = 0usize;
    for client_id in 1..=100 {
        let group = (client_id - 1) / cap;
        let page_a = format!("page-a-{group}");
        let page_b = format!("page-b-{group}");
        let entries = [here(client_id)];
        let (by_a, by_b) = tokio::join!(
            postmortem.claim(&replica_a, &page_a, &entries),
            postmortem.claim(&replica_b, &page_b, &entries),
        );
        assert_eq!(
            by_a.len() + by_b.len(),
            1,
            "cursor {client_id}: {by_a:?} and {by_b:?}"
        );
    }
    for group in 0..=(99 / cap) {
        of_a += released_clients(&replica_a.release_socket(&format!("page-a-{group}"))).len();
        of_b += released_clients(&replica_b.release_socket(&format!("page-b-{group}"))).len();
    }
    assert_eq!(of_a + of_b, 100);
    Ok(())
}

#[tokio::test]
async fn the_claims_of_a_replica_that_crashed_expire() -> TestResult {
    let (Some(valkey_a), Some(valkey_b)) = (connection().await?, connection().await?) else {
        return Ok(());
    };
    let postmortem = Postmortem::new();
    let replica_a = postmortem
        .replica(&valkey_a)
        .with_ttl(Duration::from_secs(2));
    let replica_b = postmortem.replica(&valkey_b);
    let mut lasts: Vec<i64> = Vec::new();
    postmortem.claim(&replica_a, "page-a", &[here(1)]).await;
    lasts.push(valkey_b.client().pttl(postmortem.key(1)).await?);
    // Without a time of its own, as long as Node's: a minute.
    postmortem.claim(&replica_b, "page-b", &[here(2)]).await;
    lasts.push(valkey_b.client().pttl(postmortem.key(2)).await?);
    assert!((1..=2_000).contains(&lasts[0]), "{lasts:?}");
    assert!((55_000..=60_000).contains(&lasts[1]), "{lasts:?}");

    // The replica dies with its page connected: nothing of it runs any more.
    drop(replica_a);
    assert_eq!(
        postmortem.claim(&replica_b, "page-b", &[here(1)]).await,
        Vec::<u64>::new()
    );
    let until = Instant::now() + Duration::from_secs(10);
    while postmortem
        .claim(&replica_b, "page-b", &[here(1)])
        .await
        .is_empty()
    {
        assert!(Instant::now() < until, "the claim never expired");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        valkey_b.get(&postmortem.key(1)).await?.as_deref(),
        Some("page-b")
    );
    Ok(())
}

#[tokio::test]
async fn a_late_release_takes_nobody_elses_claim() -> TestResult {
    let (Some(valkey_a), Some(valkey_b)) = (connection().await?, connection().await?) else {
        return Ok(());
    };
    let first = Postmortem::new();
    let replica_a = first.replica(&valkey_a);
    let replica_b = first.replica(&valkey_b);
    let rooms: Vec<Postmortem> = std::iter::once(first)
        .chain((1..30).map(|_| Postmortem {
            key_prefix: String::new(),
            ..Postmortem::new()
        }))
        .collect();
    let key_prefix = rooms[0].key_prefix.clone();
    let rooms: Vec<Postmortem> = rooms
        .into_iter()
        .map(|mut room| {
            room.key_prefix = key_prefix.clone();
            room
        })
        .collect();
    // Released across multiple rooms and script batches while staying within the per-room cap.
    for (room_idx, room) in rooms.iter().enumerate() {
        let base = (room_idx as u64) * 15;
        let cursors: Vec<AwarenessEntry> = (1..=15).map(|n| here(base + n)).collect();
        assert_eq!(room.claim(&replica_a, "page-a", &cursors).await.len(), 15);
    }

    // The first of them expired meanwhile, and a page of another replica speaks for it now.
    valkey_b.delete(&rooms[0].key(1)).await?;
    assert_eq!(rooms[0].claim(&replica_b, "page-b", &[here(1)]).await, [1]);
    assert_eq!(
        released_clients(&replica_a.release_socket("page-a")).len(),
        450
    );
    for (room_idx, client_id) in [
        (0, 2),
        (13, 200),
        (13, 201),
        (26, 400),
        (26, 401),
        (29, 450),
    ] {
        rooms[room_idx]
            .wait_for_owner(&valkey_b, client_id, None)
            .await?;
    }
    assert_eq!(
        valkey_b.get(&rooms[0].key(1)).await?.as_deref(),
        Some("page-b")
    );
    Ok(())
}

#[tokio::test]
async fn leaving_one_postmortem_or_one_project_gives_up_its_cursors_alone() -> TestResult {
    let Some(valkey) = connection().await? else {
        return Ok(());
    };
    let first = Postmortem::new();
    let second = Postmortem {
        key_prefix: first.key_prefix.clone(),
        ..Postmortem::new()
    };
    let replica = first.replica(&valkey);
    first.claim(&replica, "page-a", &[here(1)]).await;
    second.claim(&replica, "page-a", &[here(2)]).await;

    let left = replica.release_room("page-a", &first.room_id);
    assert_eq!(released_clients(left.as_slice()), [1]);
    first.wait_for_owner(&valkey, 1, None).await?;
    assert_eq!(valkey.get(&second.key(2)).await?.as_deref(), Some("page-a"));

    let other_project = Uuid::new_v4().to_string();
    assert!(replica.release_project("page-a", &other_project).is_empty());
    assert_eq!(
        released_clients(&replica.release_project("page-a", TENANT)),
        [2]
    );
    second.wait_for_owner(&valkey, 2, None).await?;
    Ok(())
}

#[tokio::test]
async fn a_refresh_renews_claims_makes_lost_ones_again_and_forgets_those_taken() -> TestResult {
    let (Some(valkey_a), Some(valkey_b)) = (connection().await?, connection().await?) else {
        return Ok(());
    };
    let postmortem = Postmortem::new();
    let replica_a = postmortem.replica(&valkey_a);
    let replica_b = postmortem.replica(&valkey_b);
    postmortem
        .claim(&replica_a, "page-a", &[here(1), here(2), here(3)])
        .await;

    // The first is about to expire, the second is gone - Valkey was restarted, say - and so was
    // the third, which a page of the other replica speaks for by now.
    let _: bool = valkey_b
        .client()
        .pexpire(postmortem.key(1), 5_000, None)
        .await?;
    valkey_b.delete(&postmortem.key(2)).await?;
    valkey_b.delete(&postmortem.key(3)).await?;
    postmortem.claim(&replica_b, "page-b", &[here(3)]).await;

    replica_a.refresh().await;

    for client_id in [1, 2] {
        let key = postmortem.key(client_id);
        assert_eq!(
            valkey_b.get(&key).await?.as_deref(),
            Some("page-a"),
            "{key}"
        );
        let lasts: i64 = valkey_b.client().pttl(&key).await?;
        assert!(lasts > 30_000, "{key} lasts {lasts} ms");
    }
    assert_eq!(
        valkey_b.get(&postmortem.key(3)).await?.as_deref(),
        Some("page-b")
    );
    // Nobody is told that a cursor which is another page's by now has left.
    assert_eq!(
        released_clients(&replica_a.release_socket("page-a")),
        [1, 2]
    );
    Ok(())
}

/// The way to Valkey from one replica, which can be stopped: what is sent over it then waits, as
/// when Valkey hangs.
struct WayToValkey {
    url: String,
    is_open: watch::Sender<bool>,
}

impl WayToValkey {
    async fn new(valkey_url: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let after_scheme = valkey_url.find("://").map_or(0, |at| at + 3);
        let start = valkey_url[after_scheme..]
            .rfind('@')
            .map_or(after_scheme, |at| after_scheme + at + 1);
        let end = valkey_url[start..]
            .find('/')
            .map_or(valkey_url.len(), |at| start + at);
        let address = valkey_url[start..end].to_string();
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!(
            "{}{}{}",
            &valkey_url[..start],
            listener.local_addr()?,
            &valkey_url[end..]
        );
        let (is_open, open) = watch::channel(true);
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let Ok(server) = TcpStream::connect(&address).await else {
                    return;
                };
                let (client_out, client_in) = client.into_split();
                let (server_out, server_in) = server.into_split();
                tokio::spawn(pass_on(client_out, server_in, open.clone()));
                tokio::spawn(pass_on(server_out, client_in, open.clone()));
            }
        });
        Ok(Self { url, is_open })
    }
}

/// Hands on what `from` says to `to`, while the way is open.
async fn pass_on(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    mut open: watch::Receiver<bool>,
) {
    let mut buffer = vec![0; 16 * 1024];
    while let Ok(read) = from.read(&mut buffer).await {
        if read == 0
            || open.wait_for(|open| *open).await.is_err()
            || to.write_all(&buffer[..read]).await.is_err()
        {
            return;
        }
    }
}

#[tokio::test]
async fn while_valkey_hangs_a_replica_decides_alone_and_its_claims_are_known_afterwards(
) -> TestResult {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let way = WayToValkey::new(&url).await?;
    let valkey_a = Arc::new(ValkeyCacheBackend::connect(&way.url).await?);
    let valkey_b = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let postmortem = Postmortem::new();
    let replica_a = postmortem.replica(&valkey_a);
    let replica_b = postmortem.replica(&valkey_b);
    assert_eq!(
        postmortem.claim(&replica_a, "page-a", &[here(1)]).await,
        [1]
    );

    way.is_open.send(false)?;
    let asked_at = Instant::now();
    assert_eq!(
        postmortem.claim(&replica_a, "page-a", &[here(2)]).await,
        [2],
        "a cursor moves on without Valkey"
    );
    assert!(
        asked_at.elapsed() < Duration::from_secs(8),
        "a cursor waited {:?} for a Valkey that hangs",
        asked_at.elapsed()
    );
    // Another page of the same replica is still refused, and at once.
    assert_eq!(
        postmortem.claim(&replica_a, "page-a2", &[here(2)]).await,
        Vec::<u64>::new()
    );

    way.is_open.send(true)?;
    replica_a.refresh().await;
    postmortem
        .wait_for_owner(&valkey_b, 2, Some("page-a"))
        .await?;
    assert_eq!(
        postmortem
            .claim(&replica_b, "page-b", &[here(1), here(2)])
            .await,
        Vec::<u64>::new()
    );
    Ok(())
}

#[tokio::test]
async fn a_replica_that_lost_valkey_goes_by_its_own_pages_at_once() -> TestResult {
    let Some(valkey) = connection().await? else {
        return Ok(());
    };
    let postmortem = Postmortem::new();
    let replica = postmortem.replica(&valkey);
    valkey.client().quit().await?;
    assert_eq!(postmortem.claim(&replica, "page-a", &[here(1)]).await, [1]);
    assert_eq!(
        postmortem
            .claim(&replica, "page-b", &[gone(1), here(2)])
            .await,
        [2]
    );
    replica.refresh().await;
    assert_eq!(released_clients(&replica.release_socket("page-a")), [1]);
    Ok(())
}

/// Sends what a page says of its cursors.
async fn say(
    page: &mut WsStream,
    postmortem: &Postmortem,
    entries: &[AwarenessEntry],
) -> TestResult {
    send_event(
        page,
        None,
        client_events::POSTMORTEM_DOCUMENT_AWARENESS,
        json!({
            "tenantId": TENANT,
            "incidentId": postmortem.incident_id,
            "update": STANDARD.encode(write_awareness_update(entries)),
        }),
    )
    .await
}

/// The cursors the next message to `page` is of, each with whether it is there.
async fn hear(page: &mut WsStream) -> Result<Vec<(u64, bool)>, Box<dyn std::error::Error>> {
    let packet = recv_socket_packet(page).await?;
    let SocketPacket::Event { args, .. } = packet else {
        return Err(format!("expected an event, got {packet:?}").into());
    };
    let event: PostmortemDocumentEvent = serde_json::from_value(args[0].clone())?;
    if event.kind != PostmortemDocumentEventKind::Awareness {
        return Err(format!("expected cursors, got {event:?}").into());
    }
    let entries = read_awareness_update(&STANDARD.decode(&event.update)?)
        .ok_or("the cursors could not be read")?;
    Ok(entries
        .iter()
        .map(|entry| (entry.client_id, entry.state.is_some()))
        .collect())
}

/// Two replicas, a page on each, and the postmortem both have open.
#[tokio::test]
async fn a_page_neither_moves_nor_takes_away_the_cursor_of_a_page_on_another_replica() -> TestResult
{
    let (Some(valkey_a), Some(valkey_b)) = (connection().await?, connection().await?) else {
        return Ok(());
    };
    let postmortem = Postmortem::new();
    let documents = Arc::new(InMemoryPostmortemDocumentStore::default());
    documents.set_incident(&postmortem.incident_id, Some("Disk full."));
    let pubsub = Arc::new(LocalPubSub::default());
    let server_on = |ownership: AwarenessOwnershipStore| {
        RealtimeServerBuilder::new(
            Arc::new(TokenAuthProvider),
            documents.clone(),
            RealtimeBus::with_pubsub(pubsub.clone()),
        )
        .awareness_ownership(ownership)
        .start()
    };
    // Renewed every second: a claim that lasts three outlives them only while it is.
    let ttl = Duration::from_secs(3);
    let server_a = server_on(postmortem.replica(&valkey_a).with_ttl(ttl)).await?;
    let server_b = server_on(postmortem.replica(&valkey_b).with_ttl(ttl)).await?;
    let (port_a, handle_a) = spawn_server(server_a.clone()).await?;
    let (port_b, handle_b) = spawn_server(server_b.clone()).await?;
    let mut alice = connect_and_handshake(port_a, ALICE).await?;
    let mut bob = connect_and_handshake(port_b, BOB).await?;
    let incident_id = &postmortem.incident_id;
    join_postmortem(&mut alice, 1, TENANT, incident_id, &[]).await?;
    join_postmortem(&mut bob, 1, TENANT, incident_id, &[]).await?;

    say(&mut alice, &postmortem, &[here(777)]).await?;
    assert_eq!(hear(&mut bob).await?, [(777, true)]);
    let alices_page = valkey_b
        .get(&postmortem.key(777))
        .await?
        .ok_or("Valkey does not know who speaks for the cursor")?;

    // Bob's page names Alice's cursor beside one of its own: what he says of hers goes nowhere.
    say(&mut bob, &postmortem, &[here(777), here(888)]).await?;
    say(&mut bob, &postmortem, &[gone(777), here(888)]).await?;
    for _ in 0..2 {
        assert_eq!(hear(&mut alice).await?, [(888, true)]);
    }

    // Her cursor stands still for longer than a claim lasts, and stays hers.
    tokio::time::sleep(ttl + Duration::from_secs(1)).await;
    postmortem
        .wait_for_owner(&valkey_b, 777, Some(&alices_page))
        .await?;
    say(&mut bob, &postmortem, &[gone(777), gone(888)]).await?;
    assert_eq!(hear(&mut alice).await?, [(888, false)]);

    // As her page goes away, Bob's is told, and whoever names the cursor next speaks for it.
    alice.close(None).await?;
    while let Some(Ok(_)) = alice.next().await {}
    assert_eq!(hear(&mut bob).await?, [(777, false)]);
    postmortem.wait_for_owner(&valkey_b, 777, None).await?;
    say(&mut bob, &postmortem, &[here(777)]).await?;
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        match valkey_a.get(&postmortem.key(777)).await? {
            Some(owner) if owner != alices_page => break,
            owner => assert!(Instant::now() < until, "{owner:?}"),
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    handle_a.abort();
    handle_b.abort();
    Ok(())
}

/// The composition root gives the server the replicas' Valkey as its session cache
/// ([`RealtimeServerBuilder::session_cache`]): the claims are kept there, under Node's keys.
#[tokio::test]
async fn a_server_with_the_replicas_valkey_keeps_its_claims_there() -> TestResult {
    let Some(valkey) = connection().await? else {
        return Ok(());
    };
    let postmortem = Postmortem::new();
    let documents = Arc::new(InMemoryPostmortemDocumentStore::default());
    documents.set_incident(&postmortem.incident_id, Some("Disk full."));
    let server = RealtimeServerBuilder::new(
        Arc::new(TokenAuthProvider),
        documents,
        RealtimeBus::in_memory(),
    )
    .session_cache(valkey.clone())
    .start()
    .await?;
    let (port, handle) = spawn_server(server.clone()).await?;
    let mut alice = connect_and_handshake(port, ALICE).await?;
    join_postmortem(&mut alice, 1, TENANT, &postmortem.incident_id, &[]).await?;
    say(&mut alice, &postmortem, &[here(4_242)]).await?;

    let key = format!(
        "oneuptime:realtime:postmortem:awareness-claim:{{{}}}:4242",
        postmortem.room_id
    );
    let until = Instant::now() + Duration::from_secs(10);
    while valkey.get(&key).await?.is_none() {
        assert!(Instant::now() < until, "{key} was never made");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let lasts: i64 = valkey.client().pttl(&key).await?;
    assert!((1..=60_000).contains(&lasts), "{lasts}");

    alice.close(None).await?;
    let until = Instant::now() + Duration::from_secs(10);
    while valkey.get(&key).await?.is_some() {
        assert!(Instant::now() < until, "{key} was never given up");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    handle.abort();
    Ok(())
}

#[tokio::test]
async fn a_single_socket_cannot_claim_more_awareness_clients_than_the_room_cap() -> TestResult {
    let postmortem = Postmortem::new();
    let replica = AwarenessOwnershipStore::new(None);
    let cap = MAX_AWARENESS_CLIENTS_PER_SOCKET_PER_ROOM as u64;

    let first_half: Vec<AwarenessEntry> = (1..=8).map(here).collect();
    let second_half: Vec<AwarenessEntry> = (9..=cap).map(here).collect();
    assert_eq!(
        postmortem.claim(&replica, "page-a", &first_half).await,
        (1..=8).collect::<Vec<_>>()
    );
    assert_eq!(
        postmortem.claim(&replica, "page-a", &second_half).await,
        (9..=cap).collect::<Vec<_>>()
    );

    // Extra distinct clients from the same socket are dropped, while updates to owned clients work.
    let overflow: Vec<AwarenessEntry> = (cap + 1..=cap + 16).map(here).collect();
    assert!(postmortem
        .claim(&replica, "page-a", &overflow)
        .await
        .is_empty());
    assert_eq!(postmortem.claim(&replica, "page-a", &[here(1)]).await, [1]);

    // Another socket in the same room can claim the overflow client IDs.
    assert_eq!(
        postmortem.claim(&replica, "page-b", &[here(cap + 1)]).await,
        [cap + 1]
    );

    // Leaving one owned client frees a slot for one new client.
    assert_eq!(
        postmortem
            .claim(&replica, "page-a", &[gone(2), here(cap + 2), here(cap + 3)])
            .await,
        [2, cap + 2]
    );
    assert_eq!(
        released_clients(&replica.release_socket("page-a")).len(),
        MAX_AWARENESS_CLIENTS_PER_SOCKET_PER_ROOM
    );
    Ok(())
}

#[tokio::test]
async fn capped_socket_claims_never_allocate_extra_valkey_keys() -> TestResult {
    let Some(valkey) = connection().await? else {
        return Ok(());
    };
    let postmortem = Postmortem::new();
    let replica = postmortem.replica(&valkey);
    let cap = MAX_AWARENESS_CLIENTS_PER_SOCKET_PER_ROOM as u64;

    let initial: Vec<AwarenessEntry> = (1..=cap).map(here).collect();
    assert_eq!(
        postmortem.claim(&replica, "page-a", &initial).await,
        (1..=cap).collect::<Vec<_>>()
    );

    // Further distinct clients are refused locally before calling Valkey: zero keys created.
    let extra: Vec<AwarenessEntry> = (cap + 1..=cap + 16).map(here).collect();
    assert!(postmortem
        .claim(&replica, "page-a", &extra)
        .await
        .is_empty());
    for client_id in cap + 1..=cap + 16 {
        assert_eq!(
            valkey.get(&postmortem.key(client_id)).await?,
            None,
            "capped client {client_id} must not allocate a Valkey key"
        );
    }

    // Updates to already-owned clients and leaves still succeed through Valkey.
    assert_eq!(
        postmortem
            .claim(&replica, "page-a", &[gone(1), here(cap + 1), here(cap + 2)])
            .await,
        [1, cap + 1]
    );
    postmortem.wait_for_owner(&valkey, 1, None).await?;
    postmortem
        .wait_for_owner(&valkey, cap + 1, Some("page-a"))
        .await?;
    assert_eq!(valkey.get(&postmortem.key(cap + 2)).await?, None);

    // Concurrent claims from the same socket also cannot exceed the cap.
    let postmortem_concurrent = Postmortem::new();
    let replica_concurrent = postmortem_concurrent.replica(&valkey);
    let batch_a: Vec<AwarenessEntry> = (1..=cap).map(here).collect();
    let batch_b: Vec<AwarenessEntry> = (cap + 1..=cap * 2).map(here).collect();
    let (kept_a, kept_b) = tokio::join!(
        postmortem_concurrent.claim(&replica_concurrent, "page-c", &batch_a),
        postmortem_concurrent.claim(&replica_concurrent, "page-c", &batch_b),
    );
    assert_eq!(
        kept_a.len() + kept_b.len(),
        MAX_AWARENESS_CLIENTS_PER_SOCKET_PER_ROOM
    );
    let mut keys_in_valkey = 0usize;
    for client_id in 1..=cap * 2 {
        if valkey
            .get(&postmortem_concurrent.key(client_id))
            .await?
            .is_some()
        {
            keys_in_valkey += 1;
        }
    }
    assert_eq!(keys_in_valkey, MAX_AWARENESS_CLIENTS_PER_SOCKET_PER_ROOM);

    let _ = replica.release_socket("page-a");
    let _ = replica_concurrent.release_socket("page-c");
    Ok(())
}

#[tokio::test]
async fn repeated_awareness_batches_on_one_websocket_are_bounded_on_broadcast_and_disconnect(
) -> TestResult {
    let postmortem = Postmortem::new();
    let documents = Arc::new(InMemoryPostmortemDocumentStore::default());
    documents.set_incident(&postmortem.incident_id, Some("Disk full."));
    let server = RealtimeServerBuilder::new(
        Arc::new(TokenAuthProvider),
        documents,
        RealtimeBus::in_memory(),
    )
    .start()
    .await?;
    let (port, handle) = spawn_server(server).await?;
    let mut alice = connect_and_handshake(port, ALICE).await?;
    let mut bob = connect_and_handshake(port, BOB).await?;
    join_postmortem(&mut alice, 1, TENANT, &postmortem.incident_id, &[]).await?;
    join_postmortem(&mut bob, 1, TENANT, &postmortem.incident_id, &[]).await?;

    let cap = MAX_AWARENESS_CLIENTS_PER_SOCKET_PER_ROOM as u64;
    let first_batch: Vec<AwarenessEntry> = (1..=cap).map(here).collect();
    let second_batch: Vec<AwarenessEntry> = (cap + 1..=cap + 16).map(here).collect();
    let third_batch: Vec<AwarenessEntry> = (cap + 17..=cap + 32).map(here).collect();

    say(&mut alice, &postmortem, &first_batch).await?;
    let heard = hear(&mut bob).await?;
    assert_eq!(heard.len(), MAX_AWARENESS_CLIENTS_PER_SOCKET_PER_ROOM);

    // Subsequent distinct batches beyond the per-socket cap must be dropped (nothing broadcast).
    say(&mut alice, &postmortem, &second_batch).await?;
    say(&mut alice, &postmortem, &third_batch).await?;

    // Updating an existing client proves the server already processed the dropped batches above.
    say(&mut alice, &postmortem, &[here(1)]).await?;
    assert_eq!(hear(&mut bob).await?, [(1, true)]);

    // Disconnecting Alice emits a bounded leave update containing only the capped client IDs.
    alice.close(None).await?;
    while let Some(Ok(_)) = alice.next().await {}
    let left = hear(&mut bob).await?;
    assert_eq!(left.len(), MAX_AWARENESS_CLIENTS_PER_SOCKET_PER_ROOM);
    assert!(left.iter().all(|(id, present)| *id <= cap && !present));

    handle.abort();
    Ok(())
}
