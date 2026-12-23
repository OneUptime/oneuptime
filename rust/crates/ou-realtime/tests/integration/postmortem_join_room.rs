//! A page joining a postmortem is in its room before the document is read (#16843, Node's
//! `Realtime.handleJoinPostmortemDocument`): an edit kept meanwhile reaches it, and a join that
//! does not come off leaves the room as it was.

use crate::postmortem_realtime_flow::{
    connect_and_handshake, join_postmortem, recv_socket_packet, send_event, send_update,
    spawn_server, TestResult, TokenAuthProvider, WsStream, ALICE, BOB, TENANT,
};
use crate::transport::{open_polling, post};
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_realtime::*;
use parking_lot::Mutex;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;
use uuid::Uuid;
use yrs::{ReadTxn as _, Transact as _};

type Failure = Box<dyn std::error::Error>;

/// A store that reads the document for a page when the test says so.
#[derive(Debug, Default)]
struct HeldStore {
    inner: InMemoryPostmortemDocumentStore,
    /// Whether a page's read waits for the test, and what it answers when it then fails.
    holds: Mutex<bool>,
    fails_with: Mutex<Option<PostmortemDocumentRefusal>>,
    reading: Notify,
    read_on: Notify,
}

#[async_trait]
impl PostmortemDocumentStore for HeldStore {
    async fn open_document(
        &self,
        tenant_id: &str,
        incident_id: &str,
        state_vector: &[u8],
    ) -> Result<(String, String), PostmortemDocumentRefusal> {
        // Read first, handed over later: what is kept meanwhile is not in it.
        let opened = self
            .inner
            .open_document(tenant_id, incident_id, state_vector)
            .await;
        let holds = *self.holds.lock();
        if holds {
            self.reading.notify_one();
            self.read_on.notified().await;
        }
        let failure = *self.fails_with.lock();
        match failure {
            Some(refusal) => Err(refusal),
            None => opened,
        }
    }

    async fn apply_update(
        &self,
        tenant_id: &str,
        incident_id: &str,
        update: &[u8],
        editor_user_id: Option<&str>,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        self.inner
            .apply_update(tenant_id, incident_id, update, editor_user_id)
            .await
    }
}

struct Postmortem {
    store: Arc<HeldStore>,
    server: Arc<RealtimeServer>,
    port: u16,
    serving: tokio::task::JoinHandle<()>,
    incident_id: String,
    room_id: String,
}

impl Drop for Postmortem {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

impl Postmortem {
    async fn open(timings: EngineTimings) -> Result<Self, Failure> {
        let store = Arc::new(HeldStore::default());
        let incident_id = Uuid::new_v4().to_string();
        store.inner.set_incident(&incident_id, Some("Disk full."));
        let bus = RealtimeBus::in_memory();
        let server = RealtimeServerBuilder::new(Arc::new(TokenAuthProvider), store.clone(), bus)
            .timings(timings)
            .start()
            .await?;
        let (port, serving) = spawn_server(server.clone()).await?;
        Ok(Self {
            store,
            server,
            port,
            serving,
            room_id: postmortem_document_room_id(TENANT, &incident_id),
            incident_id,
        })
    }

    /// The pages in the postmortem's room.
    fn pages(&self) -> Vec<String> {
        self.server.rooms().sockets_in_room(&self.room_id)
    }

    /// Asks to join as `ws`, and waits until its document is being read.
    async fn start_joining(&self, ws: &mut WsStream, ack_id: u64) -> TestResult {
        *self.store.holds.lock() = true;
        self.ask_to_join(ws, ack_id).await?;
        tokio::time::timeout(Duration::from_secs(10), self.store.reading.notified()).await?;
        *self.store.holds.lock() = false;
        Ok(())
    }

    async fn ask_to_join(&self, ws: &mut WsStream, ack_id: u64) -> TestResult {
        let request = json!({
            "tenantId": TENANT,
            "incidentId": self.incident_id,
            "stateVector": "",
        });
        let event = client_events::JOIN_POSTMORTEM_DOCUMENT;
        send_event(ws, Some(ack_id), event, request).await
    }

    /// Why the join `ack_id` of `ws` was refused.
    async fn refusal(ws: &mut WsStream, ack_id: u64) -> Result<PostmortemDocumentRefusal, Failure> {
        loop {
            match recv_socket_packet(ws).await? {
                SocketPacket::Ack {
                    ack_id: Some(answered),
                    args,
                    ..
                } if answered == ack_id => {
                    return match serde_json::from_value(args[0].clone())? {
                        PostmortemDocumentJoinAnswer::Refused { refusal, .. } => Ok(refusal),
                        joined => Err(format!("joined: {joined:?}").into()),
                    };
                }
                // What the page is told beside the answer.
                SocketPacket::Event { .. } => {}
                other => return Err(format!("unexpected: {other:?}").into()),
            }
        }
    }
}

/// An edit someone else makes while a page's document is read is not in what it read. In the room
/// already, the page is handed it as it is made; joined after the read, it would show neither the
/// edit nor the ones after it, which build on it, until it joined again.
#[tokio::test]
async fn an_edit_kept_while_the_document_is_read_reaches_the_page_joining() -> TestResult {
    let postmortem = Postmortem::open(EngineTimings::default()).await?;
    let incident = &postmortem.incident_id;
    let mut bob = connect_and_handshake(postmortem.port, BOB).await?;
    let (bobs, _) = join_postmortem(&mut bob, 1, TENANT, incident, &[]).await?;

    let mut alice = connect_and_handshake(postmortem.port, ALICE).await?;
    postmortem.start_joining(&mut alice, 1).await?;
    assert_eq!(postmortem.pages().len(), 2);

    let before = bobs.transact().state_vector();
    apply_markdown_to_ydoc(&bobs, "Disk full.\n\nCleared the logs.");
    let edit = bobs.transact().encode_state_as_update_v1(&before);
    let saved = send_update(&mut bob, 2, TENANT, incident, &edit).await?;
    let is_saved = PostmortemDocumentUpdateAnswer::Saved { is_saved: true };
    assert_eq!(saved, is_saved);
    postmortem.store.read_on.notify_one();

    // Handed the document as it was read, and the edit, whichever comes first.
    let (mut document, mut edits) = (None, Vec::new());
    while document.is_none() || edits.is_empty() {
        match recv_socket_packet(&mut alice).await? {
            SocketPacket::Ack { args, .. } => {
                let answer = serde_json::from_value(args[0].clone())?;
                let PostmortemDocumentJoinAnswer::Joined { update, .. } = answer else {
                    return Err(format!("not joined: {answer:?}").into());
                };
                document = Some(STANDARD.decode(update)?);
            }
            SocketPacket::Event { event, args, .. } if event == postmortem.room_id => {
                let event: PostmortemDocumentEvent = serde_json::from_value(args[0].clone())?;
                assert_eq!(event.kind, PostmortemDocumentEventKind::Update);
                edits.push(STANDARD.decode(event.update)?);
            }
            other => return Err(format!("unexpected: {other:?}").into()),
        }
    }
    assert_eq!(edits, [edit]);
    Ok(())
}

#[tokio::test]
async fn a_join_whose_document_cannot_be_read_leaves_the_room() -> TestResult {
    let postmortem = Postmortem::open(EngineTimings::default()).await?;
    let mut alice = connect_and_handshake(postmortem.port, ALICE).await?;
    for (ack_id, failure) in [
        (1, PostmortemDocumentRefusal::Failed),
        // The incident is gone.
        (2, PostmortemDocumentRefusal::NotAuthorized),
    ] {
        *postmortem.store.fails_with.lock() = Some(failure);
        postmortem.start_joining(&mut alice, ack_id).await?;
        assert_eq!(postmortem.pages().len(), 1);
        postmortem.store.read_on.notify_one();
        assert_eq!(Postmortem::refusal(&mut alice, ack_id).await?, failure);
        assert_eq!(postmortem.pages(), Vec::<String>::new());
    }
    Ok(())
}

/// A page joins again when its connection comes back, to catch up. Refused, it is still where it
/// was: it goes on hearing the others.
#[tokio::test]
async fn a_page_joining_again_keeps_its_room_when_the_document_cannot_be_read() -> TestResult {
    let postmortem = Postmortem::open(EngineTimings::default()).await?;
    let mut alice = connect_and_handshake(postmortem.port, ALICE).await?;
    join_postmortem(&mut alice, 1, TENANT, &postmortem.incident_id, &[]).await?;
    let pages = postmortem.pages();
    assert_eq!(pages.len(), 1);

    let failure = PostmortemDocumentRefusal::Failed;
    *postmortem.store.fails_with.lock() = Some(failure);
    postmortem.ask_to_join(&mut alice, 2).await?;
    assert_eq!(Postmortem::refusal(&mut alice, 2).await?, failure);
    assert_eq!(postmortem.pages(), pages);
    Ok(())
}

/// A session that ends while the document is read takes the page out of the room, one it was in
/// before too, and it is not handed the document.
#[tokio::test]
async fn a_session_ended_while_the_document_is_read_is_out_of_the_room() -> TestResult {
    for was_in_room in [false, true] {
        let postmortem = Postmortem::open(EngineTimings::default()).await?;
        let mut alice = connect_and_handshake(postmortem.port, ALICE).await?;
        if was_in_room {
            join_postmortem(&mut alice, 1, TENANT, &postmortem.incident_id, &[]).await?;
        }
        postmortem.start_joining(&mut alice, 2).await?;
        let pages = postmortem.pages();
        assert_eq!(pages.len(), 1);
        postmortem.server.sessions().end_socket(&pages[0]);
        postmortem.store.read_on.notify_one();
        assert_eq!(
            Postmortem::refusal(&mut alice, 2).await?,
            PostmortemDocumentRefusal::AuthenticationRequired
        );
        assert_eq!(postmortem.pages(), Vec::<String>::new());
    }
    Ok(())
}

/// Someone who loses their read of the postmortem is put out of its room. Put out while the
/// document is read, they are not handed what they may no longer read, nor let back in.
#[tokio::test]
async fn a_page_put_out_while_the_document_is_read_is_not_handed_it() -> TestResult {
    let postmortem = Postmortem::open(EngineTimings::default()).await?;
    let mut alice = connect_and_handshake(postmortem.port, ALICE).await?;
    postmortem.start_joining(&mut alice, 1).await?;
    let pages = postmortem.pages();
    assert_eq!(pages.len(), 1);
    postmortem
        .server
        .rooms()
        .leave(&pages[0], &postmortem.room_id);
    postmortem.store.read_on.notify_one();
    assert_eq!(
        Postmortem::refusal(&mut alice, 1).await?,
        PostmortemDocumentRefusal::NotAuthorized
    );
    assert_eq!(postmortem.pages(), Vec::<String>::new());
    Ok(())
}

/// A page that goes away while its document is read is in no room once it is read: nothing would
/// ever take it out again.
#[tokio::test]
async fn a_page_gone_while_its_document_is_read_takes_no_place_in_the_room() -> TestResult {
    // A page on long-polling, closed by the server as its pings go unanswered.
    let postmortem = Postmortem::open(EngineTimings {
        ping_interval: Duration::from_secs(1),
        ping_timeout: Duration::from_millis(500),
        ..EngineTimings::default()
    })
    .await?;
    let http = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{}{REALTIME_SOCKET_PATH}", postmortem.port);
    let sid = open_polling(&http, &base).await?;
    post(&http, &base, &sid, "40").await?;

    *postmortem.store.holds.lock() = true;
    let join = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(1),
        event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
        args: vec![json!({
            "tenantId": TENANT,
            "incidentId": postmortem.incident_id,
            "stateVector": "",
        })],
    }
    .encode_engine_frame();
    let gone = async {
        postmortem.store.reading.notified().await;
        while postmortem.server.connected_socket_count() > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        postmortem.store.read_on.notify_one();
    };
    // Answered once the join is over.
    let (joined, ()) = tokio::join!(post(&http, &base, &sid, &join), gone);
    joined?;
    assert_eq!(postmortem.pages(), Vec::<String>::new());
    Ok(())
}
