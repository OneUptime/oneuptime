//! What a page may hear is gone once it is taken away, also when the change comes while the
//! server decides about it, and when the server did not hear of the change itself.

use super::node_parity_events::{connected, heard_until_quiet, send_event, ClientWs};
use super::*;
use ou_cache::{CacheError, PubSubBackend, PubSubEvent};
use tokio::sync::{mpsc, Notify};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What a server asks its provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Question {
    MayJoin,
    WhoReads,
    MayReadThePostmortem,
}

/// A provider that can hold one of its answers, found already, until the test lets it go, and
/// keeps what it was told.
#[derive(Debug)]
struct HoldsAnAnswer {
    inner: Arc<MockAuthProvider>,
    holds: Mutex<Option<Question>>,
    is_found: Notify,
    goes_on: Notify,
    /// Each change it was told of, with how many joins and rechecks were asked before.
    told: Mutex<Vec<(AccessChange, usize)>>,
}

impl HoldsAnAnswer {
    fn new(clock: Arc<dyn RealtimeClock>) -> Arc<Self> {
        Arc::new(Self {
            inner: MockAuthProvider::new(clock),
            holds: Mutex::default(),
            is_found: Notify::new(),
            goes_on: Notify::new(),
            told: Mutex::default(),
        })
    }

    fn hold(&self, question: Question) {
        *self.holds.lock() = Some(question);
    }

    /// Waits until the answer to be held is found.
    async fn found(&self) -> TestResult {
        Ok(tokio::time::timeout(Duration::from_secs(10), self.is_found.notified()).await?)
    }

    fn let_go(&self) {
        self.goes_on.notify_one();
    }

    async fn wait_if_held(&self, question: Question) {
        let is_held = self.holds.lock().take_if(|held| *held == question);
        if is_held.is_some() {
            self.is_found.notify_one();
            self.goes_on.notified().await;
        }
    }

    fn joins_asked(&self) -> usize {
        self.inner.auth_calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl RealtimeAuthProvider for HoldsAnAnswer {
    async fn authenticate_join(
        &self,
        creds: &HandshakeCredentials,
        tenant_id: &str,
        model_name: Option<&str>,
    ) -> Result<HandshakeAuthResult, AuthProviderError> {
        let answer = self.inner.authenticate_join(creds, tenant_id, model_name);
        let answer = answer.await;
        self.wait_if_held(Question::MayJoin).await;
        answer
    }

    async fn load_reader(
        &self,
        identity: &RealtimeReaderIdentity,
        project_id: &str,
    ) -> Result<Option<RealtimeReader>, AuthProviderError> {
        let answer = self.inner.load_reader(identity, project_id).await;
        self.wait_if_held(Question::WhoReads).await;
        answer
    }

    async fn reads_every_record(&self, reader: &RealtimeReader, model_name: &str) -> bool {
        self.inner.reads_every_record(reader, model_name).await
    }

    async fn get_readable_ids(
        &self,
        reader: &RealtimeReader,
        model_name: &str,
        model_ids: &[String],
        include_deleted: bool,
    ) -> Result<Vec<String>, AuthProviderError> {
        self.inner
            .get_readable_ids(reader, model_name, model_ids, include_deleted)
            .await
    }

    async fn check_postmortem_access(
        &self,
        reader: &RealtimeReader,
        incident_id: &str,
    ) -> Result<PostmortemAccess, AuthProviderError> {
        let answer = self.inner.check_postmortem_access(reader, incident_id);
        let answer = answer.await;
        self.wait_if_held(Question::MayReadThePostmortem).await;
        answer
    }

    async fn session_lengths(&self) -> Result<Option<SessionLengths>, AuthProviderError> {
        self.inner.session_lengths().await
    }

    fn access_changed(&self, change: &AccessChange) {
        let told = (change.clone(), self.joins_asked());
        self.told.lock().push(told);
    }
}

fn of_user_1() -> RealtimeReaderIdentity {
    RealtimeReaderIdentity {
        user_id: USER_1.to_string(),
        is_master_admin: false,
    }
}

/// Who somebody is in a project is read, and forgotten before the read is through: what it found
/// may be what was before, so it answers this once and is not kept.
#[tokio::test]
async fn a_reader_forgotten_while_it_is_read_is_not_kept() -> TestResult {
    type Forget = fn(&RealtimeReaders);
    let forgets: [(&str, Forget); 4] = [
        ("in the project", |readers| {
            readers.forget_user(USER_1, Some(TENANT_1))
        }),
        ("everywhere", |readers| readers.forget_user(USER_1, None)),
        ("the project", |readers| readers.forget_project(TENANT_1)),
        ("all", |readers| readers.clear()),
    ];
    for (name, forget) in forgets {
        let clock = Arc::new(ManualRealtimeClock::new(1_700_000_000_000));
        let provider = HoldsAnAnswer::new(clock.clone());
        let readers = RealtimeReaders::with_config(30_000, 100, clock);
        provider.hold(Question::WhoReads);
        let person = of_user_1();
        let read = readers.get_reader(provider.as_ref(), &person, TENANT_1);
        let forgotten = async {
            provider.found().await?;
            forget(&readers);
            provider.let_go();
            TestResult::Ok(())
        };
        let (read, forgotten) = tokio::join!(read, forgotten);
        forgotten?;
        assert!(read?.is_some(), "{name}");
        assert!(readers.is_empty(), "{name}: kept");

        // The next one is, when nothing was forgotten meanwhile.
        for _ in 0..2 {
            let read = readers.get_reader(provider.as_ref(), &person, TENANT_1);
            assert!(read.await?.is_some(), "{name}");
        }
        assert_eq!(readers.len(), 1, "{name}");
        let reads = provider.inner.load_reader_calls.load(Ordering::SeqCst);
        assert_eq!(reads, 2, "{name}");
    }
    Ok(())
}

/// A server of one page, its WebSocket, and the provider they ask.
struct Page {
    provider: Arc<HoldsAnAnswer>,
    server: Arc<RealtimeServer>,
    serving: tokio::task::JoinHandle<()>,
    ws: ClientWs,
    socket_id: String,
}

impl Drop for Page {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

impl Page {
    async fn open() -> Result<Self, Box<dyn std::error::Error>> {
        let provider = HoldsAnAnswer::new(Arc::new(SystemRealtimeClock));
        let server = RealtimeServer::new(provider.clone());
        let (port, serving) = spawn_server(server.clone()).await?;
        let (ws, socket_id) = connected(port, "user-token=tok-user-1").await?;
        Ok(Self {
            provider,
            server,
            serving,
            ws,
            socket_id,
        })
    }

    fn is_in(&self, room: &str) -> bool {
        self.server.rooms().is_in_room(&self.socket_id, room)
    }

    /// From now on the page's person may do `access` with every postmortem.
    fn may_with_the_postmortem(&self, access: PostmortemAccess) {
        let mut may = self.provider.inner.postmortem_access.lock();
        may.insert(USER_1.to_string(), access);
    }

    async fn hears(&mut self) -> Vec<String> {
        heard_until_quiet(&mut self.ws, 300).await
    }
}

/// What takes a page's access to the project away, the change told of it, and what the page then
/// hears.
struct Loss {
    name: &'static str,
    take: fn(&MockAuthProvider),
    change: AccessChange,
    heard: Vec<String>,
}

fn told_page(event: &str, payload: serde_json::Value) -> String {
    SocketPacket::event(event, payload).encode_engine_frame()
}

fn losses() -> Vec<Loss> {
    let in_project = json!({ "tenantId": TENANT_1 });
    let rooms_left = told_page(server_events::PROJECT_ROOMS_LEFT, in_project.clone());
    vec![
        Loss {
            name: "the project asks for SSO",
            take: |provider| {
                let mut asking = provider.sso_required_projects.lock();
                asking.insert(TENANT_1.to_string());
            },
            change: AccessChange::SignInRulesChanged {
                project_id: Some(TENANT_1.to_string()),
            },
            heard: vec![
                rooms_left.clone(),
                told_page(server_events::SSO_AUTHORIZATION_REQUIRED, in_project),
            ],
        },
        Loss {
            name: "the project is blocked",
            take: |provider| {
                let mut blocked = provider.blocked_projects.lock();
                blocked.insert(TENANT_1.to_string());
            },
            change: AccessChange::ProjectBlockChanged {
                project_id: TENANT_1.to_string(),
            },
            heard: vec![rooms_left.clone()],
        },
        Loss {
            name: "the account is blocked",
            take: |provider| {
                provider.blocked_users.lock().insert(USER_1.to_string());
            },
            change: AccessChange::AccountChanged {
                user_id: USER_1.to_string(),
            },
            heard: vec![told_page(server_events::AUTHENTICATION_REQUIRED, json!({}))],
        },
        Loss {
            name: "nobody knows what changed",
            take: |provider| {
                let mut blocked = provider.blocked_projects.lock();
                blocked.insert(TENANT_1.to_string());
            },
            change: AccessChange::AllAccessChanged,
            heard: vec![rooms_left],
        },
    ]
}

/// A page is let into a room, and what lets it in is taken away before it is there: the pages in
/// the rooms were asked about without it, so it is asked about once it is in.
#[tokio::test]
async fn a_page_that_joins_while_its_access_is_taken_away_does_not_stay() -> TestResult {
    let of_incidents = json!({
        "modelName": "Incident",
        "modelType": "Postgres",
        "eventType": "Update",
        "tenantId": TENANT_1,
    });
    let joins = [
        (
            client_events::LISTEN_TO_PROJECT_USAGE,
            json!({ "tenantId": TENANT_1 }),
            project_usage_room_id(TENANT_1),
        ),
        (
            client_events::LISTEN_TO_MODEL_EVENT,
            of_incidents,
            model_room_id(TENANT_1, "Incident", ModelEventType::Update),
        ),
    ];
    for (event, payload, room) in joins {
        for loss in losses() {
            let name = format!("{event}: {}", loss.name);
            let mut page = Page::open().await?;
            page.provider.hold(Question::MayJoin);
            send_event(&mut page.ws, event, Some(1), payload.clone()).await?;
            page.provider.found().await?;
            (loss.take)(&page.provider.inner);
            page.server.apply_access_change(loss.change).await;
            assert!(!page.is_in(&room), "{name}");
            page.provider.let_go();

            let heard = page.hears().await;
            let (answer, told) = heard.split_first().ok_or("no answer")?;
            assert!(answer.contains("Joined"), "{name}: {answer}");
            assert_eq!(told, loss.heard, "{name}");
            assert!(!page.is_in(&room), "{name}");
        }
    }
    Ok(())
}

/// A change that takes nothing from the page that joins meanwhile leaves it in the room, and a
/// page that joins with no change meanwhile is not asked about twice.
#[tokio::test]
async fn a_page_that_may_still_hear_stays_in_the_room_it_joined() -> TestResult {
    let mut page = Page::open().await?;
    let join = json!({ "tenantId": TENANT_1 });
    let room = project_usage_room_id(TENANT_1);
    let event = client_events::LISTEN_TO_PROJECT_USAGE;
    page.provider.hold(Question::MayJoin);
    send_event(&mut page.ws, event, Some(1), join.clone()).await?;
    page.provider.found().await?;
    let of_someone_else = AccessChange::AccountChanged {
        user_id: USER_2.to_string(),
    };
    page.server.apply_access_change(of_someone_else).await;
    page.provider.let_go();
    assert_eq!(page.hears().await.len(), 1);
    assert!(page.is_in(&room));
    assert_eq!(page.provider.joins_asked(), 2);

    send_event(&mut page.ws, event, Some(2), join).await?;
    assert_eq!(page.hears().await.len(), 1);
    assert!(page.is_in(&room));
    assert_eq!(page.provider.joins_asked(), 3);
    Ok(())
}

/// What takes the postmortem alone away.
fn postmortem_losses() -> Vec<Loss> {
    let permissions_changed = |user: Option<&str>| AccessChange::PermissionsChanged {
        user_id: user.map(str::to_string),
        project_id: Some(TENANT_1.to_string()),
    };
    let changes = [
        (
            "the person's permissions",
            permissions_changed(Some(USER_1)),
        ),
        ("everybody's permissions", permissions_changed(None)),
        ("anything", AccessChange::AllAccessChanged),
    ];
    let loss = |(name, change)| Loss {
        name,
        take: |provider| {
            let mut may_read = provider.postmortem_access.lock();
            may_read.insert(USER_1.to_string(), PostmortemAccess::Denied);
        },
        change,
        heard: Vec::new(),
    };
    changes.into_iter().map(loss).collect()
}

/// A postmortem is not handed to a page whose person may read it no more, wherever the change
/// comes while the join is decided.
#[tokio::test]
async fn a_postmortem_is_not_handed_over_once_it_may_not_be_read() -> TestResult {
    let room = postmortem_document_room_id(TENANT_1, INCIDENT_1);
    let document = json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "stateVector": ""});
    let questions = [
        Question::MayJoin,
        Question::WhoReads,
        Question::MayReadThePostmortem,
    ];
    for held in questions {
        for loss in postmortem_losses().into_iter().chain(losses()) {
            let name = format!("{} at {held:?}", loss.name);
            let mut page = Page::open().await?;
            page.provider.hold(held);
            let event = client_events::JOIN_POSTMORTEM_DOCUMENT;
            send_event(&mut page.ws, event, Some(1), document.clone()).await?;
            page.provider.found().await?;
            (loss.take)(&page.provider.inner);
            page.server.apply_access_change(loss.change).await;
            page.provider.let_go();

            // It may be told before that it left the project's rooms.
            let mut answer = recv_text(&mut page.ws).await?;
            while !answer.starts_with("431") {
                answer = recv_text(&mut page.ws).await?;
            }
            assert!(answer.contains(r#""isJoined":false"#), "{name}: {answer}");
            assert!(!answer.contains("stateVector"), "{name}: {answer}");
            assert!(!page.is_in(&room), "{name}");
        }
    }
    Ok(())
}

/// What may take an incident from its readers, as the pages are told of it.
const CHANGES_OF_INCIDENTS: [(&str, ModelEventType); 4] = [
    ("Incident", ModelEventType::Update),
    ("Incident", ModelEventType::Delete),
    ("IncidentOwnerTeam", ModelEventType::Delete),
    ("IncidentOwnerUser", ModelEventType::Delete),
];

/// A postmortem is not handed to a page whose person may read it no more once the incident
/// changed or lost an owner, wherever that comes while the join is decided.
#[tokio::test]
async fn a_postmortem_is_not_handed_over_once_its_incident_is_out_of_reach() -> TestResult {
    let room = postmortem_document_room_id(TENANT_1, INCIDENT_1);
    let document = json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "stateVector": ""});
    let questions = [
        Question::MayJoin,
        Question::WhoReads,
        Question::MayReadThePostmortem,
    ];
    for held in questions {
        for (model, event_type) in CHANGES_OF_INCIDENTS {
            let name = format!("{model} {event_type:?} at {held:?}");
            let mut page = Page::open().await?;
            page.provider.hold(held);
            let event = client_events::JOIN_POSTMORTEM_DOCUMENT;
            send_event(&mut page.ws, event, Some(1), document.clone()).await?;
            page.provider.found().await?;
            page.may_with_the_postmortem(PostmortemAccess::Denied);
            page.server
                .emit_model_event(TENANT_1, model, event_type, INCIDENT_1)
                .await;
            page.provider.let_go();

            let answer = recv_text(&mut page.ws).await?;
            assert!(answer.contains(r#""isJoined":false"#), "{name}: {answer}");
            assert!(!page.is_in(&room), "{name}");
        }
    }
    Ok(())
}

/// A change of an incident asks about the pages in its postmortem, and a lost owner about those
/// in each of the project's: the ones whose person may read it no more leave it.
#[tokio::test]
async fn a_changed_incident_puts_out_who_may_read_its_postmortem_no_more() -> TestResult {
    let room = postmortem_document_room_id(TENANT_1, INCIDENT_1);
    let document = json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "stateVector": ""});
    let elsewhere = [
        (TENANT_1, "Incident", ModelEventType::Update, INCIDENT_2),
        (TENANT_2, "Incident", ModelEventType::Update, INCIDENT_1),
        (
            TENANT_2,
            "IncidentOwnerUser",
            ModelEventType::Delete,
            INCIDENT_1,
        ),
        (TENANT_1, "Alert", ModelEventType::Update, INCIDENT_1),
        (
            TENANT_1,
            "IncidentOwnerUser",
            ModelEventType::Create,
            INCIDENT_1,
        ),
    ];
    for (model, event_type) in CHANGES_OF_INCIDENTS {
        let name = format!("{model} {event_type:?}");
        let mut page = Page::open().await?;
        let event = client_events::JOIN_POSTMORTEM_DOCUMENT;
        send_event(&mut page.ws, event, Some(1), document.clone()).await?;
        assert_eq!(page.hears().await.len(), 1);

        // Whoever may still read it stays in it, also when they may write it no more.
        page.may_with_the_postmortem(PostmortemAccess::ReadOnly);
        page.server
            .emit_model_event(TENANT_1, model, event_type, INCIDENT_1)
            .await;
        assert!(page.is_in(&room), "{name}");

        page.may_with_the_postmortem(PostmortemAccess::Denied);
        for (tenant, model, event_type, id) in elsewhere {
            page.server
                .emit_model_event(tenant, model, event_type, id)
                .await;
            assert!(page.is_in(&room), "{name}, after {model} {event_type:?}");
        }
        page.server
            .emit_model_event(TENANT_1, model, event_type, INCIDENT_1)
            .await;
        assert!(!page.is_in(&room), "{name}");
    }
    Ok(())
}

/// When anything may have changed, all that is kept of who may do what is forgotten before the
/// first page is asked about, and then every page is.
#[tokio::test]
async fn when_anything_may_have_changed_every_page_is_asked_about_again() -> TestResult {
    let mut page = Page::open().await?;
    let usage = json!({ "tenantId": TENANT_1 });
    let event = client_events::LISTEN_TO_PROJECT_USAGE;
    send_event(&mut page.ws, event, Some(1), usage).await?;
    let document = json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "stateVector": ""});
    let event = client_events::JOIN_POSTMORTEM_DOCUMENT;
    send_event(&mut page.ws, event, Some(2), document).await?;
    assert_eq!(page.hears().await.len(), 2);
    let rooms = [
        project_usage_room_id(TENANT_1),
        postmortem_document_room_id(TENANT_1, INCIDENT_1),
    ];
    assert_eq!(page.server.readers().len(), 1);

    // Nothing was taken away: the page stays where it is, and is asked about once a project.
    let everything = AccessChange::AllAccessChanged;
    let asked = page.provider.joins_asked();
    page.server.apply_access_change(everything.clone()).await;
    assert_eq!(
        *page.provider.told.lock(),
        [(everything.clone(), asked)],
        "told before the first page is asked about"
    );
    assert_eq!(page.provider.joins_asked(), asked + 1);
    assert_eq!(page.hears().await, Vec::<String>::new());
    assert!(rooms.iter().all(|room| page.is_in(room)));

    // The postmortem alone: it leaves that room.
    let may_read = &page.provider.inner.postmortem_access;
    let denied = PostmortemAccess::Denied;
    may_read.lock().insert(USER_1.to_string(), denied);
    page.server.apply_access_change(everything.clone()).await;
    assert!(page.is_in(&rooms[0]) && !page.is_in(&rooms[1]));

    // The project: it leaves that too, and is told.
    let blocked = &page.provider.inner.blocked_projects;
    blocked.lock().insert(TENANT_1.to_string());
    page.server.apply_access_change(everything.clone()).await;
    assert!(!page.is_in(&rooms[0]));
    let in_project = json!({ "tenantId": TENANT_1 });
    assert_eq!(
        page.hears().await,
        [told_page(server_events::PROJECT_ROOMS_LEFT, in_project)]
    );
    assert!(page.server.readers().is_empty());

    // The lengths of sessions: one that is over by them ends.
    let ended_at_once = SessionLengths {
        standard: SessionLengthRule {
            length_ms: Some(1),
            idle_timeout_ms: None,
        },
        sso: SessionLengthRule::default(),
    };
    *page.provider.inner.session_lengths.lock() = Some(ended_at_once);
    page.server.apply_access_change(everything).await;
    assert!(page.server.sessions().has_ended(&page.socket_id));
    Ok(())
}

/// A Pub/Sub backend that sends its subscribers what the test does.
#[derive(Debug, Default)]
struct Scripted {
    subscribers: Mutex<Vec<(String, mpsc::Sender<PubSubEvent>)>>,
}

impl Scripted {
    async fn send(&self, channel: &str, event: PubSubEvent) -> TestResult {
        let subscribers = self.subscribers.lock().clone();
        for (_, to) in subscribers.iter().filter(|(on, _)| on == channel) {
            to.send(event.clone()).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl PubSubBackend for Scripted {
    async fn publish(&self, _channel: &str, _payload: String) -> Result<(), CacheError> {
        Ok(())
    }

    async fn subscribe(&self, _channel: &str) -> Result<mpsc::Receiver<String>, CacheError> {
        Err(CacheError::Backend("ask for its events".to_string()))
    }

    async fn subscribe_events(
        &self,
        channel: &str,
    ) -> Result<mpsc::Receiver<PubSubEvent>, CacheError> {
        let (tx, rx) = mpsc::channel(8);
        self.subscribers.lock().push((channel.to_string(), tx));
        Ok(rx)
    }
}

/// A connection made again after it was lost: what other servers told of meanwhile was missed.
#[tokio::test]
async fn a_server_that_missed_changes_of_access_is_told_that_anything_may_have_changed(
) -> TestResult {
    let pubsub = Arc::new(Scripted::default());
    let bus = RealtimeBus::with_pubsub(pubsub.clone());
    let mut changes = bus.subscribe_access_changes().await?;
    let account_changed = AccessChange::AccountChanged {
        user_id: USER_1.to_string(),
    };
    let told = json!({
        "origin": "another",
        "change": { "kind": "AccountChanged", "userId": USER_1 },
    });
    for event in [
        PubSubEvent::ResyncRequired,
        PubSubEvent::Message(told.to_string()),
    ] {
        pubsub.send(ACCESS_CHANGES_CHANNEL, event).await?;
    }
    for expected in [AccessChange::AllAccessChanged, account_changed] {
        let heard = tokio::time::timeout(Duration::from_secs(3), changes.recv()).await?;
        assert_eq!(heard, Some(expected));
    }

    // What the servers send each other for their pages goes on without a word about it.
    let mut cluster = bus.subscribe_cluster().await?;
    let opened = ClusterMessage::PollingSessionOpened {
        origin: "another".to_string(),
        sid: "a-session".to_string(),
    };
    for event in [
        PubSubEvent::ResyncRequired,
        PubSubEvent::Message(serde_json::to_string(&opened)?),
    ] {
        pubsub.send(REALTIME_CLUSTER_CHANNEL, event).await?;
    }
    let heard = tokio::time::timeout(Duration::from_secs(3), cluster.recv()).await?;
    assert_eq!(heard, Some(opened));
    Ok(())
}

/// What a server tells the others once a backup is restored.
#[tokio::test]
async fn the_word_after_a_restore_reaches_the_live_updates() -> TestResult {
    let cache = Arc::new(LocalCacheBackend::new(100));
    let bus = RealtimeBus::with_pubsub(cache.clone());
    let mut changes = bus.subscribe_access_changes().await?;
    announce_access_change(cache.as_ref(), AccessChange::AllAccessChanged).await?;
    let heard = tokio::time::timeout(Duration::from_secs(3), changes.recv()).await?;
    assert_eq!(heard, Some(AccessChange::AllAccessChanged));
    Ok(())
}
