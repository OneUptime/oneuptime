//! The model events of the database layer's writes, told to the pages of every replica: which
//! writes are told (as Node's models declare it), how they are merged, and two replicas
//! sharing one Valkey, each telling its pages what was written, or edited, on the other.

use futures::{SinkExt as _, StreamExt as _};
use http::HeaderValue;
use ou_auth::crypto_tokens::{JsonWebToken, TokenSigningKey, UserSessionClaims};
use ou_auth::store::{IdentityStore, InMemoryIdentityStore, UserRecord};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState};
use ou_cache::{CacheError, PubSubBackend, ValkeyCacheBackend};
use ou_db_pg::{
    find_table, AccessChange, InMemoryPgExecutor, InteractionProps, PgExecutor, PgRow, PgService,
    PgServiceConfig, RealtimeEvent, RealtimeEventEmitter, SqlxPgExecutor, UpdateBy, UserPermission,
    UserTenantAccessPermission,
};
use ou_realtime::*;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The models Node's `@TableMetadata` says tell their writes, read from Node's model files.
fn node_realtime_models() -> Result<BTreeMap<String, RealtimeEventsOn>, Box<dyn std::error::Error>>
{
    let models = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../packages/Common/Models/DatabaseModels");
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(models)? {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("ts") {
            continue;
        }
        let source = std::fs::read_to_string(&path)?;
        let Some(start) = source.find("enableRealtimeEventsOn: {") else {
            continue;
        };
        let block = source[start..].split('}').next().ok_or("the flags end")?;
        let is_on = |kind: &str| block.contains(&format!("{kind}: true"));
        let table = source
            .split("tableName: \"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .ok_or_else(|| format!("{} names its table", path.display()))?;
        found.insert(
            table.to_string(),
            RealtimeEventsOn {
                create: is_on("create"),
                update: is_on("update"),
                delete: is_on("delete"),
            },
        );
    }
    Ok(found)
}

#[test]
fn the_models_that_tell_their_writes_are_node_s() -> TestResult {
    let node = node_realtime_models()?;
    let rust: BTreeMap<String, RealtimeEventsOn> = REALTIME_EVENT_MODELS
        .iter()
        .map(|(name, on)| (name.to_string(), *on))
        .collect();
    assert_eq!(rust, node);
    for (name, on) in REALTIME_EVENT_MODELS {
        assert_eq!(realtime_events_on(name), Some(*on));
        let _table = find_table(name).ok_or("a model of the database")?;
        assert_eq!(
            sends_realtime_event(name, ModelEventType::Create),
            on.create
        );
        assert_eq!(
            sends_realtime_event(name, ModelEventType::Delete),
            on.delete
        );
        // `sends_realtime_event` checks `enableRealtimeEventsOn` alone so direct writers
        // (AIRun, DataSecurityIssuePullRequest, SecurityCasePullRequest, SecurityCaseStepCheck)
        // are delivered; generic PgService updates apply `workflow_update` in PgService.
        assert_eq!(
            sends_realtime_event(name, ModelEventType::Update),
            on.update
        );
    }
    assert!(sends_realtime_event("Incident", ModelEventType::Update));
    assert!(sends_realtime_event("AIRun", ModelEventType::Update));
    assert!(sends_realtime_event(
        "DataSecurityIssuePullRequest",
        ModelEventType::Update
    ));
    assert!(sends_realtime_event(
        "SecurityCasePullRequest",
        ModelEventType::Update
    ));
    assert!(sends_realtime_event(
        "SecurityCaseStepCheck",
        ModelEventType::Update
    ));
    assert_eq!(realtime_events_on("Project"), None);
    assert!(!sends_realtime_event("Project", ModelEventType::Create));
    Ok(())
}

fn event(table: &str, verb: &str, record_id: &str, tenant_id: Option<&str>) -> RealtimeEvent {
    RealtimeEvent {
        table_name: table.to_string(),
        event_type: verb.to_string(),
        record_id: record_id.to_string(),
        tenant_id: tenant_id.map(str::to_string),
    }
}

/// The deliveries `rx` hears until it has been quiet a while.
async fn deliveries(rx: &mut mpsc::Receiver<ClusterMessage>) -> Vec<ClusterMessage> {
    let mut heard = Vec::new();
    while let Ok(Some(message)) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await
    {
        heard.push(message);
    }
    heard
}

#[tokio::test]
async fn an_emitter_tells_only_what_node_tells() -> TestResult {
    let bus = RealtimeBus::in_memory();
    let mut heard = bus.subscribe_cluster().await?;
    let emitter = RealtimeModelEventEmitter::new(&bus);
    let tenant = Uuid::new_v4().to_string();
    let record = Uuid::new_v4().to_string();

    // A model that tells nothing, a kind it does not tell, no project, a verb that is no write.
    emitter
        .emit_realtime(event("Project", "create", &record, Some(&tenant)))
        .await;
    emitter
        .emit_realtime(event(
            "ServiceLevelObjective",
            "create",
            &record,
            Some(&tenant),
        ))
        .await;
    emitter
        .emit_realtime(event("AlertOwnerTeam", "update", &record, Some(&tenant)))
        .await;
    emitter
        .emit_realtime(event("Incident", "create", &record, None))
        .await;
    emitter
        .emit_realtime(event("Incident", "create", &record, Some("  ")))
        .await;
    emitter
        .emit_realtime(event("Incident", "read", &record, Some(&tenant)))
        .await;
    assert_eq!(deliveries(&mut heard).await, Vec::new());

    // Every kind it tells, under its project as rooms name it.
    let upper = tenant.to_ascii_uppercase();
    for verb in ["create", "update", "delete"] {
        emitter
            .emit_realtime(event("Incident", verb, &record, Some(&upper)))
            .await;
    }
    let heard = deliveries(&mut heard).await;
    let kinds: Vec<(String, String, ModelEventType, Vec<String>)> = heard
        .into_iter()
        .filter_map(|message| match message {
            ClusterMessage::ModelEvents {
                tenant_id,
                model_name,
                event_type,
                model_ids,
                ..
            } => Some((tenant_id, model_name, event_type, model_ids)),
            _ => None,
        })
        .collect();
    let told = |event_type| {
        (
            tenant.clone(),
            "Incident".to_string(),
            event_type,
            vec![record.clone()],
        )
    };
    assert_eq!(kinds.len(), 3);
    for event_type in [
        ModelEventType::Create,
        ModelEventType::Update,
        ModelEventType::Delete,
    ] {
        assert!(kinds.contains(&told(event_type)));
    }
    Ok(())
}

#[tokio::test]
async fn an_emitter_merges_what_waits_into_deliveries_of_at_most_a_hundred() -> TestResult {
    let bus = RealtimeBus::in_memory();
    let mut heard = bus.subscribe_cluster().await?;
    let emitter = RealtimeModelEventEmitter::new(&bus);
    let tenant = Uuid::new_v4().to_string();
    let records: Vec<String> = (0..250).map(|_| Uuid::new_v4().to_string()).collect();
    for record in &records {
        emitter
            .emit_realtime(event("Incident", "create", record, Some(&tenant)))
            .await;
    }
    let mut told = Vec::new();
    for message in deliveries(&mut heard).await {
        if let ClusterMessage::ModelEvents {
            origin, model_ids, ..
        } = message
        {
            // Its own member of the bus: every server on it hears it, this process's too.
            assert_ne!(origin, bus.node_id());
            assert!(model_ids.len() <= MAX_EVENTS_PER_DELIVERY);
            told.extend(model_ids);
        }
    }
    assert_eq!(told, records);

    // More than are let wait are dropped, as Node drops them; the rest still go.
    let bounded =
        RealtimeModelEventEmitter::with_batcher(&bus, ModelEventBatcher::with_limits(2, 3));
    let records: Vec<String> = (0..5).map(|_| Uuid::new_v4().to_string()).collect();
    for record in &records {
        bounded
            .emit_realtime(event("Alert", "delete", record, Some(&tenant)))
            .await;
    }
    let told: Vec<String> = deliveries(&mut heard)
        .await
        .into_iter()
        .flat_map(|message| match message {
            ClusterMessage::ModelEvents { model_ids, .. } => model_ids,
            _ => Vec::new(),
        })
        .collect();
    assert_eq!(told, records[..3].to_vec());

    // And events come again once those went.
    let later = Uuid::new_v4().to_string();
    bounded
        .emit_realtime(event("Alert", "delete", &later, Some(&tenant)))
        .await;
    let told = deliveries(&mut heard).await;
    assert_eq!(told.len(), 1);
    Ok(())
}

/// A pub/sub that takes nothing.
#[derive(Debug)]
struct Unreachable;

#[async_trait::async_trait]
impl PubSubBackend for Unreachable {
    async fn publish(&self, _channel: &str, _payload: String) -> Result<(), CacheError> {
        Err(CacheError::Backend("unreachable".to_string()))
    }

    async fn subscribe(&self, _channel: &str) -> Result<mpsc::Receiver<String>, CacheError> {
        Err(CacheError::Backend("unreachable".to_string()))
    }
}

#[tokio::test]
async fn a_delivery_the_bus_cannot_take_is_lost_and_the_next_still_goes() -> TestResult {
    let bus = RealtimeBus::with_pubsub(Arc::new(Unreachable));
    let emitter =
        RealtimeModelEventEmitter::with_batcher(&bus, ModelEventBatcher::with_limits(1, 1));
    let tenant = Uuid::new_v4().to_string();
    // The write is never held up, nor failed: the first delivery is lost.
    emitter
        .emit_realtime(event("Incident", "create", "a", Some(&tenant)))
        .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    // The queue was emptied: the next is taken, and lost the same way.
    emitter
        .emit_realtime(event("Incident", "create", "b", Some(&tenant)))
        .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    Ok(())
}

// ============================================================================
// Two replicas sharing one Valkey
// ============================================================================

/// What the replicas read: accounts, projects, permissions and records, shared as the
/// replicas of one cluster share PostgreSQL.
struct Cluster {
    key: TokenSigningKey,
    identities: Arc<InMemoryIdentityStore>,
    resolver: Arc<InMemoryAuthResolver>,
    executor: Arc<InMemoryPgExecutor>,
    store: Arc<InMemoryPostmortemDocumentStore>,
}

/// One replica: its server, listening, and the database layer it writes through.
struct Replica {
    server: Arc<RealtimeServer>,
    service: Arc<PgService>,
    port: u16,
    serving: tokio::task::JoinHandle<()>,
}

impl Drop for Replica {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

impl Cluster {
    fn new() -> Self {
        Self {
            key: TokenSigningKey::from_encryption_secret(Some(&format!(
                "realtime-cluster-{}",
                Uuid::new_v4()
            ))),
            identities: Arc::new(InMemoryIdentityStore::new()),
            resolver: Arc::new(InMemoryAuthResolver::new(format!(
                "unused-{}",
                Uuid::new_v4()
            ))),
            executor: Arc::new(InMemoryPgExecutor::new()),
            store: Arc::new(InMemoryPostmortemDocumentStore::default()),
        }
    }

    /// A replica on its own connection to Valkey at `url`, its writes told on its bus.
    async fn replica(&self, url: &str) -> Result<Replica, Box<dyn std::error::Error>> {
        let valkey = ValkeyCacheBackend::connect(url).await?;
        self.replica_on(RealtimeBus::with_pubsub(Arc::new(valkey)))
            .await
    }

    /// A replica on `bus`, its writes told there.
    async fn replica_on(&self, bus: RealtimeBus) -> Result<Replica, Box<dyn std::error::Error>> {
        let config = PgServiceConfig {
            realtime_emitter: Some(Arc::new(RealtimeModelEventEmitter::new(&bus))),
            ..PgServiceConfig::default()
        };
        let service = Arc::new(PgService::new(self.executor.clone(), config));
        let provider = Arc::new(PgRealtimeAuthProvider::new(RealtimeAuthSources {
            signing_key: self.key.clone(),
            identities: self.identities.clone(),
            resolver: self.resolver.clone(),
            service: service.clone(),
        }));
        let server = RealtimeServer::with_components(
            provider,
            bus,
            Arc::new(RealtimeReaders::new()),
            Arc::new(RealtimeSessions::new()),
            self.store.clone(),
        );
        server.start_cluster_listeners().await?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let router = server.router();
        let serving = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(Replica {
            server,
            service,
            port,
            serving,
        })
    }

    /// A project with a member signed in, and their token.
    async fn member(&self) -> Result<(String, String), Box<dyn std::error::Error>> {
        let project = self.project();
        let (_, token) = self.person(&project, "ProjectMember").await?;
        Ok((project, token))
    }

    /// Gives `user` the one `permission` in the project.
    fn let_have(&self, user: &str, project: &str, permission: &str) {
        self.resolver.set_user_tenant_permissions(
            user,
            project,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow(permission)],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    }

    fn project(&self) -> String {
        let project = Uuid::new_v4().to_string();
        self.resolver.add_project(ProjectAuthState {
            project_id: project.clone(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        project
    }

    /// Somebody of the project who holds `permission` and is signed in, and their token.
    async fn person(
        &self,
        project: &str,
        permission: &str,
    ) -> Result<(String, String), Box<dyn std::error::Error>> {
        let user = Uuid::new_v4().to_string();
        self.identities
            .upsert_user(UserRecord {
                id: user.clone(),
                email: format!("{user}@example.com"),
                name: "Member".to_string(),
                timezone: None,
                clock_format: None,
                language: None,
                profile_pic_id: None,
                password_hash: format!("unused-{}", Uuid::new_v4()),
                password_salt: None,
                is_password_generated: false,
                is_email_verified: true,
                is_blocked: false,
                is_master_admin: false,
                enable_two_factor_auth: false,
                reset_password_token: None,
                reset_password_expires_at: None,
                magic_link_token: None,
                magic_link_expires_at: None,
            })
            .await?;
        let session = self
            .identities
            .create_session(&user, true, None, None)
            .await?;
        self.let_have(&user, project, permission);
        let token = JsonWebToken::sign_user_login_token(
            &self.key,
            &UserSessionClaims {
                user_id: user.clone(),
                email: format!("{user}@example.com"),
                name: "Member".to_string(),
                timezone: None,
                is_master_admin: false,
                is_global_login: true,
                session_id: session.id,
                signed_in_at: None,
                last_active_at: None,
            },
            15 * 60,
            None,
        )?;
        Ok((user, token))
    }
}

/// A page signed in with `token`, connected to the replica on `port` over a WebSocket.
async fn page(port: u16, token: &str) -> Result<Ws, Box<dyn std::error::Error>> {
    let url = format!("ws://127.0.0.1:{port}{REALTIME_SOCKET_PATH}?EIO=4&transport=websocket");
    let mut request = url.into_client_request()?;
    request.headers_mut().insert(
        http::header::COOKIE,
        HeaderValue::from_str(&format!("user-token={token}"))?,
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(request).await?;
    let open = next_text(&mut ws).await?;
    assert!(open.starts_with("0{"));
    ws.send(Message::Text("40".into())).await?;
    assert!(next_text(&mut ws).await?.starts_with("40{\"sid\":"));
    Ok(ws)
}

async fn next_text(ws: &mut Ws) -> Result<String, Box<dyn std::error::Error>> {
    for _ in 0..FRAMES_WAITED_THROUGH {
        let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await?
            .ok_or("the page was closed")??;
        if let Message::Text(text) = frame {
            return Ok(text.to_string());
        }
    }
    Err("no text came".into())
}

/// Sends `event` with `payload` and waits for its answer.
async fn ask(
    ws: &mut Ws,
    ack_id: u64,
    event: &str,
    payload: Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let packet = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(ack_id),
        event: event.to_string(),
        args: vec![payload],
    };
    ws.send(Message::Text(packet.encode_engine_frame().into()))
        .await?;
    let prefix = format!("43{ack_id}");
    for _ in 0..FRAMES_WAITED_THROUGH {
        let text = next_text(ws).await?;
        if let Some(answer) = text.strip_prefix(&prefix) {
            let mut args: Vec<Value> = serde_json::from_str(answer)?;
            return Ok(args.pop().ok_or("an answer")?);
        }
    }
    Err("no answer came".into())
}

/// How many frames a page reads through for the one it waits for.
const FRAMES_WAITED_THROUGH: usize = 100;

/// The next event a page hears in `room`, skipping the rest.
async fn heard_in(ws: &mut Ws, room: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let prefix = format!("42[\"{room}\",");
    for _ in 0..FRAMES_WAITED_THROUGH {
        let text = next_text(ws).await?;
        if let Some(payload) = text.strip_prefix(&prefix) {
            let payload = payload.strip_suffix(']').ok_or("an event's payload")?;
            return Ok(serde_json::from_str(payload)?);
        }
    }
    Err(format!("nothing was heard in {room}").into())
}

/// Asserts that `ws` receives no event in `room` over a short settle window.
async fn heard_nothing_in(ws: &mut Ws, room: &str) -> TestResult {
    let prefix = format!("42[\"{room}\",");
    let deadline = tokio::time::Instant::now() + Duration::from_millis(350);
    while let Ok(Some(frame)) = tokio::time::timeout_at(deadline, ws.next()).await {
        if let Message::Text(text) = frame? {
            if text.starts_with(&prefix) {
                return Err(format!("unexpected event in {room}: {text}").into());
            }
        }
    }
    Ok(())
}

/// Drains `ClusterMessage::ReadersBefore` questions sent for `project` over `rx`.
async fn readers_before_for(
    rx: &mut mpsc::Receiver<ClusterMessage>,
    project: &str,
) -> Vec<(String, Vec<String>)> {
    let mut asked = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
    while let Ok(Some(message)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if let ClusterMessage::ReadersBefore {
            tenant_id,
            model_name,
            model_ids,
            ..
        } = message
        {
            if tenant_id.eq_ignore_ascii_case(project) {
                asked.push((model_name, model_ids));
            }
        }
    }
    asked
}

#[tokio::test]
async fn a_write_on_one_replica_reaches_the_pages_of_every_replica() -> TestResult {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let cluster = Cluster::new();
    let writer = cluster.replica(&url).await?;
    let other = cluster.replica(&url).await?;
    let (project, token) = cluster.member().await?;

    let listen = json!({
        "modelName": "Incident",
        "modelType": "Postgres",
        "eventType": "Create",
        "tenantId": project,
    });
    let mut here = page(writer.port, &token).await?;
    let mut there = page(other.port, &token).await?;
    for ws in [&mut here, &mut there] {
        let answer = ask(ws, 1, client_events::LISTEN_TO_MODEL_EVENT, listen.clone()).await?;
        assert_eq!(answer, json!({ "outcome": "Joined" }));
    }

    // Written through the writer's database layer, as the API writes it.
    let table = find_table("Incident").ok_or("Incident is a model")?;
    let row: PgRow = serde_json::from_value(json!({
        "projectId": project,
        "title": "Written on one replica",
    }))?;
    let mut props = InteractionProps::root();
    props.tenant_id = Some(project.clone());
    let created = writer
        .service
        .create(table, row, &props, Vec::new())
        .await?;
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("the record's id")?
        .to_string();

    let room = model_room_id(&project, "Incident", ModelEventType::Create);
    for ws in [&mut here, &mut there] {
        assert_eq!(heard_in(ws, &room).await?, json!({ "modelId": id }));
    }
    assert_eq!(writer.server.connected_socket_count(), 1);
    assert_eq!(other.server.connected_socket_count(), 1);
    Ok(())
}

#[tokio::test]
async fn a_postmortem_edit_on_one_replica_reaches_its_readers_on_every_replica() -> TestResult {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let cluster = Cluster::new();
    let first = cluster.replica(&url).await?;
    let second = cluster.replica(&url).await?;
    let (project, token) = cluster.member().await?;
    let incident = Uuid::new_v4().to_string();
    let row: PgRow = serde_json::from_value(json!({
        "_id": incident,
        "projectId": project,
        "title": "Edited on two replicas",
    }))?;
    cluster.executor.seed_row("Incident", row);

    let target = json!({ "tenantId": project, "incidentId": incident, "stateVector": "" });
    let mut editor = page(first.port, &token).await?;
    let mut reader = page(second.port, &token).await?;
    for ws in [&mut editor, &mut reader] {
        let answer = ask(
            ws,
            1,
            client_events::JOIN_POSTMORTEM_DOCUMENT,
            target.clone(),
        )
        .await?;
        assert_eq!(answer["isJoined"], json!(true));
        assert_eq!(answer["canEdit"], json!(true));
    }

    let update = edit_of(&incident);
    let answer = ask(
        &mut editor,
        2,
        client_events::POSTMORTEM_DOCUMENT_UPDATE,
        json!({ "tenantId": project, "incidentId": incident, "update": update }),
    )
    .await?;
    assert_eq!(answer, json!({ "isSaved": true }));
    let room = postmortem_document_room_id(&project, &incident);
    let heard = heard_in(&mut reader, &room).await?;
    assert_eq!(heard["update"], json!(update));
    Ok(())
}

/// What takes from somebody the right to write a postmortem they have open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Loss {
    IncidentMadePrivate,
    OwnerTakenOff,
    PermissionTakenAway,
}

/// Whoever loses the right to write a postmortem has the next thing they write in it refused,
/// however long they have it open; whoever may read it no more leaves it, and hears no more of it.
#[tokio::test]
async fn an_open_postmortem_takes_no_more_from_who_may_write_it_no_more() -> TestResult {
    let cluster = Cluster::new();
    let replica = cluster.replica_on(RealtimeBus::in_memory()).await?;
    let table = |name: &str| find_table(name).ok_or("no such table");
    for loss in [
        Loss::IncidentMadePrivate,
        Loss::OwnerTakenOff,
        Loss::PermissionTakenAway,
    ] {
        let project = cluster.project();
        let (member, token) = cluster.person(&project, "ProjectMember").await?;
        let (_, admins_token) = cluster.person(&project, "ProjectAdmin").await?;
        let incident = Uuid::new_v4();
        let owner = Uuid::new_v4();
        let somebody = Uuid::new_v4().to_string();
        let rows = [
            (
                "Incident",
                json!({
                    "_id": incident.to_string(),
                    "projectId": project,
                    "title": "Written together",
                    "isPrivate": loss == Loss::OwnerTakenOff,
                }),
            ),
            (
                "IncidentOwnerUser",
                json!({
                    "_id": owner.to_string(),
                    "projectId": project,
                    "incidentId": incident.to_string(),
                    "userId": if loss == Loss::OwnerTakenOff { &member } else { &somebody },
                }),
            ),
        ];
        for (name, row) in rows {
            cluster
                .executor
                .seed_row(name, serde_json::from_value(row)?);
        }

        let mut open = page(replica.port, &token).await?;
        let mut admins = page(replica.port, &admins_token).await?;
        let document =
            json!({ "tenantId": project, "incidentId": incident.to_string(), "stateVector": "" });
        for ws in [&mut open, &mut admins] {
            let join = client_events::JOIN_POSTMORTEM_DOCUMENT;
            let answer = ask(ws, 1, join, document.clone()).await?;
            assert_eq!(answer["canEdit"], json!(true), "{loss:?}: {answer}");
        }
        let written = || {
            json!({
                "tenantId": project,
                "incidentId": incident.to_string(),
                "update": edit_of(&incident.to_string()),
            })
        };
        let update = client_events::POSTMORTEM_DOCUMENT_UPDATE;
        let answer = ask(&mut open, 2, update, written()).await?;
        assert_eq!(answer, json!({ "isSaved": true }), "{loss:?}");

        let root = InteractionProps::root();
        match loss {
            Loss::IncidentMadePrivate => {
                let private: PgRow = serde_json::from_value(json!({ "isPrivate": true }))?;
                replica
                    .service
                    .update_one_by_id(table("Incident")?, incident, private, None, &root)
                    .await?;
            }
            Loss::OwnerTakenOff => {
                replica
                    .service
                    .delete_one_by_id(table("IncidentOwnerUser")?, owner, true, &root)
                    .await?;
            }
            Loss::PermissionTakenAway => {
                cluster.let_have(&member, &project, "Viewer");
                let change = AccessChange::PermissionsChanged {
                    user_id: Some(member.clone()),
                    project_id: Some(project.clone()),
                };
                replica.server.apply_access_change(change).await;
            }
        }
        let answer = ask(&mut open, 3, update, written()).await?;
        assert_eq!(answer["isSaved"], json!(false), "{loss:?}: {answer}");

        // Whoever may still read it hears what the others write, and nobody else.
        let room = postmortem_document_room_id(&project, &incident.to_string());
        let still_reads = loss == Loss::PermissionTakenAway;
        let pages_in_it = if still_reads { 2 } else { 1 };
        let rooms = replica.server.rooms();
        let settled = async {
            while rooms.sockets_in_room(&room).len() != pages_in_it {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), settled).await?;
        let answer = ask(&mut admins, 2, update, written()).await?;
        assert_eq!(answer, json!({ "isSaved": true }), "{loss:?}");
        if still_reads {
            heard_in(&mut open, &room).await?;
        } else {
            heard_nothing_in(&mut open, &room).await?;
        }
    }
    Ok(())
}

/// An edit of `incident`'s postmortem, as a page sends it.
fn edit_of(incident: &str) -> String {
    use base64::Engine as _;
    use yrs::{ReadTxn as _, Transact as _, XmlFragment as _};
    let doc = yrs::Doc::new();
    let fragment = doc.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
    let mut txn = doc.transact_mut();
    fragment.insert(
        &mut txn,
        0,
        yrs::XmlTextPrelim::new(format!("edit of {incident}")),
    );
    drop(txn);
    let update = doc
        .transact()
        .encode_state_as_update_v1(&yrs::StateVector::default());
    base64::engine::general_purpose::STANDARD.encode(update)
}

/// Issue #15861 end-to-end over real PostgreSQL + real Valkey + WebSocket:
/// - No-op scalar, read-narrowing (`isPrivate`), M2M (`labels`), and already-on switch
///   (`isArchived`) updates emit ZERO live-update frames to open pages and send ZERO
///   `ReadersBefore` cluster questions.
/// - An already-on switch preserves `archivedAt`, `archivedByUserId`, and `lastModifiedByUserId`.
/// - A DB-computed column (`UpdateBy.row_write_sql`) emits when PostgreSQL stores a changed value
///   (public incident `isVisibleOnStatusPage: false -> true`) and stays quiet when PostgreSQL
///   evaluates to the value already stored (public incident already `true`, or private incident
///   staying `false`).
/// - A real read-narrowing update (`isPrivate: false -> true`) sends `ReadersBefore` and delivers
///   the update to the open page that could read the incident before so it drops it.
#[tokio::test]
async fn unchanged_updates_emit_nothing_while_real_and_db_computed_changes_emit_over_pg_and_valkey(
) -> TestResult {
    let Some(valkey_url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    let cluster = Cluster::new();
    let (project, member_token) = cluster.member().await?;
    let project_uuid = Uuid::parse_str(&project)?;
    let state_uuid = Uuid::new_v4();
    let severity_uuid = Uuid::new_v4();
    let label_uuid = Uuid::new_v4();
    let owner_one = Uuid::new_v4();
    let owner_two = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Realtime PG', $2)"#,
    )
    .bind(project_uuid)
    .bind(format!("realtime-pg-{project_uuid}"))
    .execute(&pool)
    .await?;
    for (uid, slug) in [(owner_one, "owner-one"), (owner_two, "owner-two")] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $3)"#,
        )
        .bind(uid)
        .bind(format!("{slug}-{uid}@example.com"))
        .bind(format!("{slug}-{uid}"))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Investigating', 'investigating', '#ff0000', 1)"#,
    )
    .bind(state_uuid)
    .bind(project_uuid)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'critical', '#ff0000', 1)"#,
    )
    .bind(severity_uuid)
    .bind(project_uuid)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'Prod', 'prod', '#0000ff')"#,
    )
    .bind(label_uuid)
    .bind(project_uuid)
    .execute(&pool)
    .await?;

    let executor: Arc<dyn PgExecutor> = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let bus = RealtimeBus::with_pubsub(Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?));
    let spy_bus =
        RealtimeBus::with_pubsub(Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?));
    let mut cluster_rx = spy_bus.subscribe_cluster().await?;

    let service = Arc::new(PgService::new(
        executor,
        PgServiceConfig {
            realtime_emitter: Some(Arc::new(RealtimeModelEventEmitter::new(&bus))),
            ..PgServiceConfig::default()
        },
    ));
    let provider = Arc::new(PgRealtimeAuthProvider::new(RealtimeAuthSources {
        signing_key: cluster.key.clone(),
        identities: cluster.identities.clone(),
        resolver: cluster.resolver.clone(),
        service: service.clone(),
    }));
    let server = RealtimeServer::with_components(
        provider,
        bus,
        Arc::new(RealtimeReaders::new()),
        Arc::new(RealtimeSessions::new()),
        cluster.store.clone(),
    );
    server.start_cluster_listeners().await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let router = server.router();
    let serving = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let _replica_guard = Replica {
        server,
        service: service.clone(),
        port,
        serving,
    };

    let mut ws = page(port, &member_token).await?;
    for (ack, model) in [(1, "Incident"), (2, "ServiceLevelObjective")] {
        let answer = ask(
            &mut ws,
            ack,
            client_events::LISTEN_TO_MODEL_EVENT,
            json!({
                "modelName": model,
                "modelType": "Postgres",
                "eventType": "Update",
                "tenantId": project,
            }),
        )
        .await?;
        assert_eq!(answer, json!({ "outcome": "Joined" }));
    }

    let incident_table = find_table("Incident").ok_or("Incident")?;
    let slo_table = find_table("ServiceLevelObjective").ok_or("ServiceLevelObjective")?;
    let mut actor_one = InteractionProps::root();
    actor_one.tenant_id = Some(project.clone());
    actor_one.user_id = Some(owner_one.to_string());
    let mut actor_two = InteractionProps::root();
    actor_two.tenant_id = Some(project.clone());
    actor_two.user_id = Some(owner_two.to_string());

    let row_obj = |val: Value| -> Result<PgRow, Box<dyn std::error::Error>> {
        Ok(val.as_object().cloned().ok_or("expected JSON object")?)
    };

    // Seed a public incident with one label and a private incident both hidden from status page.
    let public_inc = service
        .create(
            incident_table,
            row_obj(json!({
                "projectId": project,
                "title": "API latency",
                "currentIncidentStateId": state_uuid.to_string(),
                "incidentSeverityId": severity_uuid.to_string(),
                "isPrivate": false,
                "isVisibleOnStatusPage": false,
                "labels": [label_uuid.to_string()],
            }))?,
            &actor_one,
            Vec::new(),
        )
        .await?
        .record;
    let public_inc_id = Uuid::parse_str(public_inc["_id"].as_str().ok_or("public _id")?)?;

    let private_inc = service
        .create(
            incident_table,
            row_obj(json!({
                "projectId": project,
                "title": "Internal audit",
                "currentIncidentStateId": state_uuid.to_string(),
                "incidentSeverityId": severity_uuid.to_string(),
                "isPrivate": true,
                "isVisibleOnStatusPage": false,
            }))?,
            &actor_one,
            Vec::new(),
        )
        .await?
        .record;
    let private_inc_id = Uuid::parse_str(private_inc["_id"].as_str().ok_or("private _id")?)?;

    // Seed an SLO and archive it with actor_one so archivedAt/archivedByUserId are stamped.
    let slo_created = service
        .create(
            slo_table,
            row_obj(json!({
                "projectId": project,
                "name": "Checkout SLO",
                "targetPercentage": 99.9,
            }))?,
            &actor_one,
            Vec::new(),
        )
        .await?
        .record;
    let slo_id = Uuid::parse_str(slo_created["_id"].as_str().ok_or("slo _id")?)?;

    let incident_room = model_room_id(&project, "Incident", ModelEventType::Update);
    let slo_room = model_room_id(&project, "ServiceLevelObjective", ModelEventType::Update);

    // Archiving transitions false -> true: emits an SLO update and stamps actor_one.
    service
        .update_one_by_id(
            slo_table,
            slo_id,
            row_obj(json!({ "isArchived": true }))?,
            None,
            &actor_one,
        )
        .await?;
    assert_eq!(
        heard_in(&mut ws, &slo_room).await?,
        json!({ "modelId": slo_id.to_string() })
    );
    let slo_archived = service
        .find_one_by_id(slo_table, slo_id, None, &actor_one)
        .await?
        .ok_or("archived SLO")?;
    let first_archived_at = slo_archived["archivedAt"]
        .as_str()
        .ok_or("archivedAt")?
        .to_string();
    assert_eq!(
        slo_archived.get("archivedByUserId"),
        Some(&json!(owner_one.to_string()))
    );

    // Drain any stray cluster messages before assertions.
    let _ = readers_before_for(&mut cluster_rx, &project).await;

    // 1. No-op scalar + read-narrowing + M2M update on public_inc -> NO event, NO ReadersBefore.
    service
        .update_one_by_id(
            incident_table,
            public_inc_id,
            row_obj(json!({
                "title": "API latency",
                "isPrivate": false,
                "labels": [label_uuid.to_string()],
            }))?,
            None,
            &actor_two,
        )
        .await?;
    heard_nothing_in(&mut ws, &incident_room).await?;
    assert!(readers_before_for(&mut cluster_rx, &project)
        .await
        .is_empty());

    // 2. Re-sending `isArchived: true` by actor_two keeps actor_one's timestamps & attribution
    //    and emits NO SLO update.
    tokio::time::sleep(Duration::from_millis(20)).await;
    service
        .update_one_by_id(
            slo_table,
            slo_id,
            row_obj(json!({ "isArchived": true }))?,
            None,
            &actor_two,
        )
        .await?;
    heard_nothing_in(&mut ws, &slo_room).await?;
    let slo_still = service
        .find_one_by_id(slo_table, slo_id, None, &actor_one)
        .await?
        .ok_or("still archived SLO")?;
    assert_eq!(
        slo_still.get("archivedAt").and_then(Value::as_str),
        Some(first_archived_at.as_str())
    );
    assert_eq!(
        slo_still.get("archivedByUserId"),
        Some(&json!(owner_one.to_string()))
    );
    assert_eq!(
        slo_still.get("lastModifiedByUserId"),
        Some(&json!(owner_one.to_string()))
    );

    // 3. DB-computed column (`row_write_sql`):
    //    (a) On public_inc (`isPrivate = false`, `isVisibleOnStatusPage = false`), PostgreSQL
    //        computes `("isPrivate" IS NOT TRUE)` -> `true`, so the row changes and emits!
    let mut show_public = UpdateBy::by_id(
        public_inc_id,
        row_obj(json!({ "isVisibleOnStatusPage": true }))?,
        actor_one.clone(),
    );
    show_public.row_write_sql.insert(
        "isVisibleOnStatusPage".to_string(),
        "(\"isPrivate\" IS NOT TRUE)".to_string(),
    );
    service.update_by(incident_table, show_public).await?;
    assert_eq!(
        heard_in(&mut ws, &incident_room).await?,
        json!({ "modelId": public_inc_id.to_string() })
    );
    let shown_row = service
        .find_one_by_id(incident_table, public_inc_id, None, &actor_one)
        .await?
        .ok_or("shown public incident")?;
    assert_eq!(shown_row.get("isVisibleOnStatusPage"), Some(&json!(true)));

    //    (b) On private_inc (`isPrivate = true`, `isVisibleOnStatusPage = false`), PostgreSQL
    //        computes `("isPrivate" IS NOT TRUE)` -> `false` (same as stored): emits NOTHING!
    let mut try_show_private = UpdateBy::by_id(
        private_inc_id,
        row_obj(json!({ "isVisibleOnStatusPage": true }))?,
        actor_one.clone(),
    );
    try_show_private.row_write_sql.insert(
        "isVisibleOnStatusPage".to_string(),
        "(\"isPrivate\" IS NOT TRUE)".to_string(),
    );
    service.update_by(incident_table, try_show_private).await?;
    heard_nothing_in(&mut ws, &incident_room).await?;
    let still_hidden = service
        .find_one_by_id(incident_table, private_inc_id, None, &actor_one)
        .await?
        .ok_or("still hidden private incident")?;
    assert_eq!(
        still_hidden.get("isVisibleOnStatusPage"),
        Some(&json!(false))
    );

    //    (c) DB-computed expression with empty literal `data` changing `title`: emits!
    let mut computed_title = UpdateBy::by_id(public_inc_id, Map::new(), actor_one.clone());
    computed_title.row_write_sql.insert(
        "title".to_string(),
        "\"title\" || ' (escalated)'".to_string(),
    );
    service.update_by(incident_table, computed_title).await?;
    assert_eq!(
        heard_in(&mut ws, &incident_room).await?,
        json!({ "modelId": public_inc_id.to_string() })
    );

    // 4. Real read-narrowing update (`isPrivate: false -> true`) asks servers before the write
    //    AND still delivers the update to the open non-owner page so it drops the record;
    //    re-writing `isPrivate: true` afterwards asks nobody and emits nothing.
    let _ = readers_before_for(&mut cluster_rx, &project).await;
    service
        .update_one_by_id(
            incident_table,
            public_inc_id,
            row_obj(json!({ "isPrivate": true }))?,
            None,
            &actor_one,
        )
        .await?;
    assert_eq!(
        heard_in(&mut ws, &incident_room).await?,
        json!({ "modelId": public_inc_id.to_string() })
    );
    let asked = readers_before_for(&mut cluster_rx, &project).await;
    assert!(
        asked
            .iter()
            .any(|(m, ids)| m == "Incident" && ids == &[public_inc_id.to_string()]),
        "expected ReadersBefore for Incident {public_inc_id}, got {asked:?}"
    );

    service
        .update_one_by_id(
            incident_table,
            public_inc_id,
            row_obj(json!({ "isPrivate": true }))?,
            None,
            &actor_one,
        )
        .await?;
    heard_nothing_in(&mut ws, &incident_room).await?;
    assert!(readers_before_for(&mut cluster_rx, &project)
        .await
        .is_empty());

    Ok(())
}

/// Deleting a private record asks open servers who could read it before the row disappears
/// (`decide_before_delete` + `emit_realtime_delete`): owners and project admins hear the delete,
/// while a project member who could not read the private record hears nothing. Deleting a public
/// record reaches all of them.
#[tokio::test]
async fn a_deleted_record_is_told_only_to_who_could_read_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    let cluster = Cluster::new();
    let project = cluster.project();
    let project_uuid = Uuid::parse_str(&project)?;
    let (owner_id, owner_token) = cluster.person(&project, "ProjectMember").await?;
    let (other_id, other_token) = cluster.person(&project, "ProjectMember").await?;
    let (_, admin_token) = cluster.person(&project, "ProjectAdmin").await?;
    let owner_uuid = Uuid::parse_str(&owner_id)?;
    let other_uuid = Uuid::parse_str(&other_id)?;
    let state_uuid = Uuid::new_v4();
    let severity_uuid = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Delete Privacy PG', $2)"#,
    )
    .bind(project_uuid)
    .bind(format!("delete-privacy-pg-{project_uuid}"))
    .execute(&pool)
    .await?;
    let team_uuid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Members', $3)"#,
    )
    .bind(team_uuid)
    .bind(project_uuid)
    .bind(format!("members-{team_uuid}"))
    .execute(&pool)
    .await?;
    for (uid, slug) in [(owner_uuid, "owner"), (other_uuid, "other")] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $3)"#,
        )
        .bind(uid)
        .bind(format!("{slug}-{uid}@example.com"))
        .bind(format!("{slug}-{uid}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (1, $1, $2, $3, true)"#,
        )
        .bind(project_uuid)
        .bind(team_uuid)
        .bind(uid)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Investigating', 'investigating', '#ff0000', 1)"#,
    )
    .bind(state_uuid)
    .bind(project_uuid)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'critical', '#ff0000', 1)"#,
    )
    .bind(severity_uuid)
    .bind(project_uuid)
    .execute(&pool)
    .await?;

    let executor: Arc<dyn PgExecutor> = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let bus = RealtimeBus::in_memory();
    let service = Arc::new(PgService::new(
        executor,
        PgServiceConfig {
            realtime_emitter: Some(Arc::new(RealtimeModelEventEmitter::new(&bus))),
            ..PgServiceConfig::default()
        },
    ));
    let provider = Arc::new(PgRealtimeAuthProvider::new(RealtimeAuthSources {
        signing_key: cluster.key.clone(),
        identities: cluster.identities.clone(),
        resolver: cluster.resolver.clone(),
        service: service.clone(),
    }));
    let server = RealtimeServer::with_components(
        provider,
        bus,
        Arc::new(RealtimeReaders::new()),
        Arc::new(RealtimeSessions::new()),
        cluster.store.clone(),
    );
    server.start_cluster_listeners().await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let router = server.router();
    let serving = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let _replica_guard = Replica {
        server,
        service: service.clone(),
        port,
        serving,
    };

    let mut ws_owner = page(port, &owner_token).await?;
    let mut ws_other = page(port, &other_token).await?;
    let mut ws_admin = page(port, &admin_token).await?;
    let listen = json!({
        "modelName": "Incident",
        "modelType": "Postgres",
        "eventType": "Delete",
        "tenantId": project,
    });
    for (ack, ws) in [&mut ws_owner, &mut ws_other, &mut ws_admin]
        .into_iter()
        .enumerate()
    {
        let answer = ask(
            ws,
            (ack + 1) as u64,
            client_events::LISTEN_TO_MODEL_EVENT,
            listen.clone(),
        )
        .await?;
        assert_eq!(answer, json!({ "outcome": "Joined" }));
    }

    let incident_table = find_table("Incident").ok_or("Incident")?;
    let owner_table = find_table("IncidentOwnerUser").ok_or("IncidentOwnerUser")?;
    let mut root = InteractionProps::root();
    root.tenant_id = Some(project.clone());
    let row_obj = |val: Value| -> Result<PgRow, Box<dyn std::error::Error>> {
        Ok(val.as_object().cloned().ok_or("expected JSON object")?)
    };

    let private_inc = service
        .create(
            incident_table,
            row_obj(json!({
                "projectId": project,
                "title": "Private incident",
                "currentIncidentStateId": state_uuid.to_string(),
                "incidentSeverityId": severity_uuid.to_string(),
                "isPrivate": true,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let private_inc_id = Uuid::parse_str(private_inc["_id"].as_str().ok_or("private _id")?)?;
    service
        .create(
            owner_table,
            row_obj(json!({
                "projectId": project,
                "incidentId": private_inc_id.to_string(),
                "userId": owner_id,
            }))?,
            &root,
            Vec::new(),
        )
        .await?;

    let public_inc = service
        .create(
            incident_table,
            row_obj(json!({
                "projectId": project,
                "title": "Public incident",
                "currentIncidentStateId": state_uuid.to_string(),
                "incidentSeverityId": severity_uuid.to_string(),
                "isPrivate": false,
            }))?,
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let public_inc_id = Uuid::parse_str(public_inc["_id"].as_str().ok_or("public _id")?)?;

    let delete_room = model_room_id(&project, "Incident", ModelEventType::Delete);

    service
        .delete_one_by_id(incident_table, private_inc_id, false, &root)
        .await?;
    assert_eq!(
        heard_in(&mut ws_owner, &delete_room).await?,
        json!({ "modelId": private_inc_id.to_string() })
    );
    assert_eq!(
        heard_in(&mut ws_admin, &delete_room).await?,
        json!({ "modelId": private_inc_id.to_string() })
    );
    heard_nothing_in(&mut ws_other, &delete_room).await?;

    service
        .delete_one_by_id(incident_table, public_inc_id, false, &root)
        .await?;
    for ws in [&mut ws_owner, &mut ws_admin, &mut ws_other] {
        assert_eq!(
            heard_in(ws, &delete_room).await?,
            json!({ "modelId": public_inc_id.to_string() })
        );
    }

    Ok(())
}

/// Resolves `AnalyticsTableName.<Member>` values from `AnalyticsTableName.ts`.
fn analytics_table_names() -> Result<HashMap<String, String>, Box<dyn std::error::Error>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../packages/Common/Types/AnalyticsDatabase/AnalyticsTableName.ts");
    let source = std::fs::read_to_string(path)?;
    let mut map = HashMap::new();
    for line in source.lines() {
        let trimmed = line.trim();
        if let Some((lhs, rhs)) = trimmed.split_once(" = \"") {
            let member = lhs.trim();
            if let Some(table) = rhs.split('"').next() {
                if !member.is_empty() && !table.is_empty() {
                    map.insert(member.to_string(), table.to_string());
                }
            }
        }
    }
    Ok(map)
}

/// The analytics models Node's `AnalyticsBaseModel` constructors say tell their writes,
/// read directly from `packages/Common/Models/AnalyticsModels/*.ts`.
fn node_analytics_realtime_models(
) -> Result<BTreeMap<String, RealtimeEventsOn>, Box<dyn std::error::Error>> {
    let table_names = analytics_table_names()?;
    let models = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../packages/Common/Models/AnalyticsModels");
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(models)? {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("ts") {
            continue;
        }
        let source = std::fs::read_to_string(&path)?;
        let Some(start) = source.find("enableRealtimeEventsOn: {") else {
            continue;
        };
        let block = source[start..].split('}').next().ok_or("the flags end")?;
        let is_on = |kind: &str| block.contains(&format!("{kind}: true"));
        let table = if let Some(literal) = source
            .split("tableName: \"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
        {
            literal.to_string()
        } else if let Some(member) = source
            .split("tableName: AnalyticsTableName.")
            .nth(1)
            .and_then(|rest| rest.split([',', '\n', '\r', ' ']).next())
        {
            table_names
                .get(member.trim())
                .cloned()
                .ok_or_else(|| format!("unknown AnalyticsTableName.{member}"))?
        } else {
            return Err(format!("{} names its table", path.display()).into());
        };
        found.insert(
            table,
            RealtimeEventsOn {
                create: is_on("create"),
                update: is_on("update"),
                delete: is_on("delete"),
            },
        );
    }
    Ok(found)
}

#[test]
fn analytics_models_that_tell_their_writes_are_node_s() -> TestResult {
    let node = node_analytics_realtime_models()?;
    let rust: BTreeMap<String, RealtimeEventsOn> = ANALYTICS_REALTIME_EVENT_MODELS
        .iter()
        .map(|(name, on)| (name.to_string(), *on))
        .collect();
    assert_eq!(rust, node);
    for (name, on) in ANALYTICS_REALTIME_EVENT_MODELS {
        assert_eq!(realtime_events_on(name), Some(*on));
        assert_eq!(
            sends_realtime_event(name, ModelEventType::Create),
            on.create
        );
        assert_eq!(
            sends_realtime_event(name, ModelEventType::Update),
            on.update
        );
        assert_eq!(
            sends_realtime_event(name, ModelEventType::Delete),
            on.delete
        );
    }
    assert!(sends_realtime_event(
        "ExceptionItemV3",
        ModelEventType::Create
    ));
    assert!(!sends_realtime_event(
        "ExceptionItemV3",
        ModelEventType::Update
    ));
    assert!(!sends_realtime_event("LogItemV3", ModelEventType::Create));
    Ok(())
}

#[derive(Debug)]
struct StubAnalyticsAccess {
    scopes_by_user: HashMap<String, AnalyticsReadScope>,
    lookups: AtomicUsize,
}

#[async_trait::async_trait]
impl AnalyticsRealtimeAccess for StubAnalyticsAccess {
    async fn read_scope(
        &self,
        props: &InteractionProps,
        _table_name: &str,
    ) -> Result<AnalyticsReadScope, AuthProviderError> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        if props.is_master_admin || props.is_root {
            return Ok(AnalyticsReadScope::project_wide());
        }
        let user_id = props
            .user_id
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        Ok(self
            .scopes_by_user
            .get(&user_id)
            .cloned()
            .unwrap_or_else(AnalyticsReadScope::nothing))
    }
}

#[tokio::test]
async fn analytics_model_events_deliver_by_service_scope_without_clickhouse_reads() -> TestResult {
    let cluster = Cluster::new();
    let project = Uuid::new_v4().to_string();
    cluster.resolver.add_project(ProjectAuthState {
        project_id: project.clone(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });

    let svc_a = Uuid::new_v4().to_string();
    let svc_b = Uuid::new_v4().to_string();

    let mut tokens = Vec::new();
    let mut user_ids = Vec::new();
    for _ in 0..3 {
        let user = Uuid::new_v4().to_string();
        cluster
            .identities
            .upsert_user(UserRecord {
                id: user.clone(),
                email: format!("{user}@example.com"),
                name: "AnalyticsMember".to_string(),
                timezone: None,
                clock_format: None,
                language: None,
                profile_pic_id: None,
                password_hash: format!("unused-{}", Uuid::new_v4()),
                password_salt: None,
                is_password_generated: false,
                is_email_verified: true,
                is_blocked: false,
                is_master_admin: false,
                enable_two_factor_auth: false,
                reset_password_token: None,
                reset_password_expires_at: None,
                magic_link_token: None,
                magic_link_expires_at: None,
            })
            .await?;
        let session = cluster
            .identities
            .create_session(&user, true, None, None)
            .await?;
        cluster.resolver.set_user_tenant_permissions(
            &user,
            &project,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectMember")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = JsonWebToken::sign_user_login_token(
            &cluster.key,
            &UserSessionClaims {
                user_id: user.clone(),
                email: format!("{user}@example.com"),
                name: "AnalyticsMember".to_string(),
                timezone: None,
                is_master_admin: false,
                is_global_login: true,
                session_id: session.id,
                signed_in_at: None,
                last_active_at: None,
            },
            15 * 60,
            None,
        )?;
        user_ids.push(user);
        tokens.push(token);
    }

    let mut scopes_by_user = HashMap::new();
    scopes_by_user.insert(
        user_ids[0].to_ascii_lowercase(),
        AnalyticsReadScope::project_wide(),
    );
    scopes_by_user.insert(
        user_ids[1].to_ascii_lowercase(),
        AnalyticsReadScope {
            readable_ids: Some(HashSet::from([svc_a.to_ascii_lowercase()])),
            blocked_ids: HashSet::new(),
        },
    );
    scopes_by_user.insert(
        user_ids[2].to_ascii_lowercase(),
        AnalyticsReadScope {
            readable_ids: None,
            blocked_ids: HashSet::from([svc_a.to_ascii_lowercase()]),
        },
    );
    let analytics_access = Arc::new(StubAnalyticsAccess {
        scopes_by_user,
        lookups: AtomicUsize::new(0),
    });

    let bus = RealtimeBus::in_memory();
    let emitter = Arc::new(RealtimeModelEventEmitter::new(&bus));
    let service = Arc::new(PgService::new(
        cluster.executor.clone(),
        PgServiceConfig::default(),
    ));
    let provider = Arc::new(
        PgRealtimeAuthProvider::new(RealtimeAuthSources {
            signing_key: cluster.key.clone(),
            identities: cluster.identities.clone(),
            resolver: cluster.resolver.clone(),
            service,
        })
        .with_analytics_access(analytics_access.clone()),
    );
    let server = RealtimeServer::with_components(
        provider,
        bus,
        Arc::new(RealtimeReaders::new()),
        Arc::new(RealtimeSessions::new()),
        cluster.store.clone(),
    );
    server.start_cluster_listeners().await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let router = server.router();
    let serving = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let mut ws_wide = page(port, &tokens[0]).await?;
    let mut ws_svc_a = page(port, &tokens[1]).await?;
    let mut ws_blocked_a = page(port, &tokens[2]).await?;

    let join_payload = json!({
        "tenantId": project,
        "modelName": "ExceptionItemV3",
        "eventType": "Create",
        "modelType": "AnalyticsDatabase"
    });
    for (idx, ws) in [&mut ws_wide, &mut ws_svc_a, &mut ws_blocked_a]
        .into_iter()
        .enumerate()
    {
        let ans = ask(
            ws,
            (idx + 1) as u64,
            client_events::LISTEN_TO_MODEL_EVENT,
            join_payload.clone(),
        )
        .await?;
        assert_eq!(ans, json!({ "outcome": "Joined" }));
    }

    let room = model_room_id(&project, "ExceptionItemV3", ModelEventType::Create);

    // Emit 3 ExceptionItemV3 creates via NDJSON (service A, service B, and unowned)
    // plus a LogItemV3 batch (which must emit nothing).
    let exc_a = Uuid::new_v4().to_string();
    let exc_b = Uuid::new_v4().to_string();
    let exc_unowned = Uuid::new_v4().to_string();
    let ndjson = format!(
        "{}\n{}\n{}\n",
        json!({ "_id": exc_a, "projectId": project, "serviceId": svc_a }),
        json!({ "_id": exc_b, "projectId": project, "serviceId": svc_b }),
        json!({ "_id": exc_unowned, "projectId": project, "serviceId": "" }),
    );
    emitter.emit_analytics_creates_from_ndjson("ExceptionItemV3", ndjson.as_bytes());
    let log_ndjson = format!(
        "{}\n",
        json!({ "_id": Uuid::new_v4().to_string(), "projectId": project, "serviceId": svc_a })
    );
    emitter.emit_analytics_creates_from_ndjson("LogItemV3", log_ndjson.as_bytes());

    // Project-wide reader hears all three.
    assert_eq!(
        heard_in(&mut ws_wide, &room).await?,
        json!({ "modelId": exc_a })
    );
    assert_eq!(
        heard_in(&mut ws_wide, &room).await?,
        json!({ "modelId": exc_b })
    );
    assert_eq!(
        heard_in(&mut ws_wide, &room).await?,
        json!({ "modelId": exc_unowned })
    );

    // Service-A scoped reader hears ONLY exc_a.
    assert_eq!(
        heard_in(&mut ws_svc_a, &room).await?,
        json!({ "modelId": exc_a })
    );
    heard_nothing_in(&mut ws_svc_a, &room).await?;

    // Blocked-service-A reader hears ONLY exc_b (not exc_a, and not unowned because not project-wide).
    assert_eq!(
        heard_in(&mut ws_blocked_a, &room).await?,
        json!({ "modelId": exc_b })
    );
    heard_nothing_in(&mut ws_blocked_a, &room).await?;

    // Second batch uses memoized scopes on each cached RealtimeReader without calling read_scope again.
    let lookups_after_first = analytics_access.lookups.load(Ordering::SeqCst);
    assert_eq!(lookups_after_first, 3);
    let exc_a_2 = Uuid::new_v4().to_string();
    emitter.emit_analytics_create("ExceptionItemV3", &project, &exc_a_2, Some(&svc_a));
    assert_eq!(
        heard_in(&mut ws_wide, &room).await?,
        json!({ "modelId": exc_a_2 })
    );
    assert_eq!(
        heard_in(&mut ws_svc_a, &room).await?,
        json!({ "modelId": exc_a_2 })
    );
    heard_nothing_in(&mut ws_blocked_a, &room).await?;
    assert_eq!(
        analytics_access.lookups.load(Ordering::SeqCst),
        lookups_after_first
    );

    // Malformed NDJSON lines, blank lines, missing fields, invalid UTF-8, and blank args are safely ignored.
    emitter.emit_analytics_creates_from_ndjson("ExceptionItemV3", b"");
    emitter.emit_analytics_creates_from_ndjson("ExceptionItemV3", &[0xff, 0xfe]);
    emitter.emit_analytics_creates_from_ndjson(
        "ExceptionItemV3",
        b"\n   \nnot-json\n{}\n{\"projectId\":\"p1\"}\n{\"_id\":\"r1\"}\n",
    );
    emitter.emit_analytics_create("ExceptionItemV3", "  ", "r1", None);
    emitter.emit_analytics_create("ExceptionItemV3", &project, "  ", None);
    emitter.emit_analytics_create("LogItemV3", &project, "r1", None);
    heard_nothing_in(&mut ws_wide, &room).await?;

    serving.abort();
    Ok(())
}
