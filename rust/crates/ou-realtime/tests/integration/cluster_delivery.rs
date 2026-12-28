//! Integration tests for #21806 (direct realtime updates for AI code tasks & linked fixes)
//! and #21807 (per-project/table delivery isolation, delivery decision timeouts, and pub/sub
//! `ResyncRequired` recovery).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::{SinkExt as _, StreamExt as _};
use http::HeaderValue;
use ou_cache::{CacheError, LocalCacheBackend, PubSubBackend, PubSubEvent};
use ou_db_pg::{
    find_table, InMemoryPgExecutor, InteractionProps, PgRow, PgService, PgServiceConfig,
    RealtimeEvent, RealtimeEventEmitter, UpdateBy,
};
use ou_realtime::*;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Notify};
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Auth provider with an optional gate that blocks `find_readable_ids` on a specific
/// `(project, model)` pair, and an optional hang-once switch for timeout testing.
#[derive(Debug)]
struct ControlledAuthProvider {
    users: HashMap<String, (String, bool)>,
    blocked_target: Option<(String, String)>,
    gate: Arc<Notify>,
    gate_opened: Arc<AtomicBool>,
    gate_entered: Arc<Notify>,
    hang_first_for_model: Option<String>,
    model_read_calls: AtomicUsize,
}

impl ControlledAuthProvider {
    fn new(users: Vec<(&str, &str, bool)>) -> Self {
        Self {
            users: users
                .into_iter()
                .map(|(tok, uid, wide)| (tok.to_string(), (uid.to_string(), wide)))
                .collect(),
            blocked_target: None,
            gate: Arc::new(Notify::new()),
            gate_opened: Arc::new(AtomicBool::new(false)),
            gate_entered: Arc::new(Notify::new()),
            hang_first_for_model: None,
            model_read_calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl RealtimeAuthProvider for ControlledAuthProvider {
    async fn authenticate_join(
        &self,
        creds: &HandshakeCredentials,
        _tenant_id: &str,
        _model_name: Option<&str>,
    ) -> Result<HandshakeAuthResult, AuthProviderError> {
        let Some(token) = creds.access_token() else {
            return Ok(HandshakeAuthResult::AuthenticationRequired);
        };
        let Some((uid, _)) = self.users.get(token) else {
            return Ok(HandshakeAuthResult::NotAuthorized);
        };
        Ok(HandshakeAuthResult::Allowed {
            session: RealtimeSocketSession {
                user_id: uid.clone(),
                is_master_admin: false,
                session_id: Some(format!("sess-{uid}")),
                issued_at_ms: 0,
                expires_at_ms: u64::MAX,
                session_facts: None,
            },
            can_read_model: true,
        })
    }

    async fn load_reader(
        &self,
        identity: &RealtimeReaderIdentity,
        project_id: &str,
    ) -> Result<Option<RealtimeReader>, AuthProviderError> {
        let project_lower = project_id.to_ascii_lowercase();
        Ok(Some(RealtimeReader::new(
            format!("{}::{project_lower}", identity.user_id),
            identity.clone(),
            project_lower,
            identity.is_master_admin,
            Vec::new(),
        )))
    }

    async fn reads_every_record(&self, reader: &RealtimeReader, model_name: &str) -> bool {
        if matches!(
            model_name,
            "AIRun"
                | "DataSecurityIssuePullRequest"
                | "SecurityCasePullRequest"
                | "SecurityCaseStepCheck"
        ) {
            return true;
        }
        self.users
            .values()
            .find(|(uid, _)| uid == &reader.identity.user_id)
            .is_some_and(|(_, wide)| *wide)
    }

    async fn get_readable_ids(
        &self,
        reader: &RealtimeReader,
        model_name: &str,
        model_ids: &[String],
        _include_deleted: bool,
    ) -> Result<Vec<String>, AuthProviderError> {
        let tenant_id = &reader.project_id;
        if let Some((target_tenant, target_model)) = &self.blocked_target {
            if tenant_id.eq_ignore_ascii_case(target_tenant)
                && model_name.eq_ignore_ascii_case(target_model)
                && !self.gate_opened.load(Ordering::SeqCst)
            {
                self.gate_entered.notify_waiters();
                while !self.gate_opened.load(Ordering::SeqCst) {
                    self.gate.notified().await;
                }
            }
        }
        if let Some(target_model) = &self.hang_first_for_model {
            if model_name.eq_ignore_ascii_case(target_model) {
                let call = self.model_read_calls.fetch_add(1, Ordering::SeqCst);
                if call == 0 {
                    std::future::pending::<()>().await;
                }
            }
        }
        Ok(model_ids
            .iter()
            .map(|id| id.trim().to_ascii_lowercase())
            .collect())
    }

    async fn check_postmortem_access(
        &self,
        _reader: &RealtimeReader,
        _incident_id: &str,
    ) -> Result<PostmortemAccess, AuthProviderError> {
        Ok(PostmortemAccess::ReadWrite)
    }
}

async fn bind_server(
    server: Arc<RealtimeServer>,
) -> Result<(u16, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let app = server.router();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((port, handle))
}

async fn connect_ws(port: u16, token: &str) -> Result<Ws, Box<dyn std::error::Error>> {
    let url = format!("ws://127.0.0.1:{port}/realtime/socket/?EIO=4&transport=websocket");
    let mut req = url.into_client_request()?;
    req.headers_mut().insert(
        "cookie",
        HeaderValue::from_str(&format!("user-token={token}"))?,
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await?;
    // Consume Engine.IO OPEN ("0{...}").
    let _ = ws.next().await.ok_or("missing OPEN")??;
    // Send Socket.IO CONNECT ("40").
    ws.send(Message::Text("40".into())).await?;
    let _ = ws.next().await.ok_or("missing SIO CONNECT")??;
    Ok(ws)
}

async fn join_room(
    ws: &mut Ws,
    ack_id: u64,
    event_name: &str,
    payload: Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let frame = format!("42{ack_id}{}", json!([event_name, payload]));
    ws.send(Message::Text(frame.into())).await?;
    let prefix = format!("43{ack_id}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let Some(Ok(Message::Text(text))) = tokio::time::timeout(Duration::from_secs(2), ws.next())
            .await
            .ok()
            .flatten()
        else {
            break;
        };
        if text == "2" {
            ws.send(Message::Text("3".into())).await?;
            continue;
        }
        if let Some(rest) = text.strip_prefix(&prefix) {
            let parsed: Vec<Value> = serde_json::from_str(rest)?;
            return Ok(parsed.into_iter().next().unwrap_or(Value::Null));
        }
    }
    Err(format!("timed out waiting for ack {ack_id}").into())
}

async fn wait_event(
    ws: &mut Ws,
    expected_room: &str,
    timeout: Duration,
) -> Result<Value, Box<dyn std::error::Error>> {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let Ok(Some(Ok(msg))) = tokio::time::timeout(remaining, ws.next()).await else {
            break;
        };
        let Message::Text(text) = msg else {
            continue;
        };
        if text == "2" {
            ws.send(Message::Text("3".into())).await?;
            continue;
        }
        if let Some(body) = text.strip_prefix("42") {
            let parsed: Vec<Value> = serde_json::from_str(body)?;
            if parsed.first().and_then(Value::as_str) == Some(expected_room) {
                return Ok(parsed.get(1).cloned().unwrap_or(Value::Null));
            }
        }
    }
    Err(format!("did not hear event on room {expected_room} within {timeout:?}").into())
}

async fn expect_no_event(ws: &mut Ws, wait: Duration) -> TestResult {
    if let Ok(Some(Ok(Message::Text(text)))) = tokio::time::timeout(wait, ws.next()).await {
        if text != "2" {
            return Err(format!("expected silence, got frame: {text}").into());
        }
    }
    Ok(())
}

/// Regression for #21806: direct `emit_realtime` updates for AIRun, DataSecurityIssuePullRequest,
/// SecurityCasePullRequest, and SecurityCaseStepCheck reach listening WebSockets (even though
/// those tables have `workflow_update = false`), while generic `PgService::update_by` stays silent.
#[tokio::test]
async fn direct_updates_for_ai_run_and_linked_fixes_reach_sockets_while_generic_updates_stay_silent(
) -> TestResult {
    let pubsub = Arc::new(LocalCacheBackend::new(256));
    let bus = RealtimeBus::with_pubsub(pubsub);
    let provider = Arc::new(ControlledAuthProvider::new(vec![("tok-1", "user-1", true)]));
    let server = RealtimeServerBuilder::new(
        provider,
        Arc::new(InMemoryPostmortemDocumentStore::default()),
        bus.clone(),
    )
    .start()
    .await?;
    let emitter = Arc::new(RealtimeModelEventEmitter::new(&bus));
    let (port, handle) = bind_server(server).await?;

    let project = Uuid::new_v4().to_string();
    let ai_run_id = Uuid::new_v4().to_string();
    let ds_pr_id = Uuid::new_v4().to_string();
    let sc_pr_id = Uuid::new_v4().to_string();
    let step_check_id = Uuid::new_v4().to_string();

    let mut ws = connect_ws(port, "tok-1").await?;
    for (idx, (model, model_id)) in [
        ("AIRun", None),
        ("AIRun", Some(ai_run_id.as_str())),
        ("DataSecurityIssuePullRequest", None),
        ("SecurityCasePullRequest", None),
        ("SecurityCaseStepCheck", None),
    ]
    .into_iter()
    .enumerate()
    {
        let mut payload = json!({
            "tenantId": project,
            "modelName": model,
            "eventType": "Update",
            "modelType": "Database",
        });
        if let Some(id) = model_id {
            payload["modelId"] = json!(id);
        }
        let ack = join_room(
            &mut ws,
            (idx + 1) as u64,
            client_events::LISTEN_TO_MODEL_EVENT,
            payload,
        )
        .await?;
        assert_eq!(ack, json!({ "outcome": "Joined" }));
    }

    // 1. Generic PgService::update_by on AIRun (workflow_update = false) stays silent.
    let mem = Arc::new(InMemoryPgExecutor::new());
    let mut seed_row: PgRow = serde_json::Map::new();
    seed_row.insert("_id".into(), json!(ai_run_id));
    seed_row.insert("projectId".into(), json!(project));
    seed_row.insert("status".into(), json!("Running"));
    mem.seed_row("AIRun", seed_row);
    let service = PgService::new(
        mem,
        PgServiceConfig {
            realtime_emitter: Some(emitter.clone()),
            ..PgServiceConfig::default()
        },
    );
    let mut query = serde_json::Map::new();
    query.insert("_id".into(), json!(ai_run_id));
    let mut data = serde_json::Map::new();
    data.insert("status".into(), json!("Cancelled"));
    let table = find_table("AIRun").ok_or("AIRun table")?;
    let _ = service
        .update_by(table, UpdateBy::new(query, data, InteractionProps::root()))
        .await?;
    expect_no_event(&mut ws, Duration::from_millis(200)).await?;

    // 2. Direct emit_realtime (CodeTaskLive / linked fixes / step checks) reaches sockets!
    emitter
        .emit_realtime(RealtimeEvent {
            table_name: "AIRun".to_string(),
            event_type: "update".to_string(),
            record_id: ai_run_id.clone(),
            tenant_id: Some(project.clone()),
        })
        .await;
    let ai_model_room = model_room_id(&project, "AIRun", ModelEventType::Update);
    let ai_record_room = record_room_id(&project, "AIRun", &ai_run_id);
    let ai_expected = HashSet::from([ai_model_room.clone(), ai_record_room.clone()]);
    let mut ai_heard: HashMap<String, Value> = HashMap::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while ai_heard.len() < ai_expected.len() && tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let Ok(Some(Ok(Message::Text(text)))) = tokio::time::timeout(remaining, ws.next()).await
        else {
            break;
        };
        if text == "2" {
            ws.send(Message::Text("3".into())).await?;
            continue;
        }
        if let Some(body) = text.strip_prefix("42") {
            let parsed: Vec<Value> = serde_json::from_str(body)?;
            if let Some(room) = parsed.first().and_then(Value::as_str) {
                if ai_expected.contains(room) {
                    ai_heard.insert(
                        room.to_string(),
                        parsed.get(1).cloned().unwrap_or(Value::Null),
                    );
                }
            }
        }
    }
    assert_eq!(
        ai_heard.get(&ai_model_room),
        Some(&json!({ "modelId": ai_run_id }))
    );
    assert_eq!(
        ai_heard.get(&ai_record_room),
        Some(&json!({ "modelId": ai_run_id }))
    );

    for (table, id) in [
        ("DataSecurityIssuePullRequest", &ds_pr_id),
        ("SecurityCasePullRequest", &sc_pr_id),
        ("SecurityCaseStepCheck", &step_check_id),
    ] {
        emitter
            .emit_realtime(RealtimeEvent {
                table_name: table.to_string(),
                event_type: "update".to_string(),
                record_id: id.clone(),
                tenant_id: Some(project.clone()),
            })
            .await;
        let room = model_room_id(&project, table, ModelEventType::Update);
        assert_eq!(
            wait_event(&mut ws, &room, Duration::from_secs(2)).await?,
            json!({ "modelId": id })
        );
    }

    handle.abort();
    Ok(())
}

/// Regression for #21807: on a two-replica cluster, a slow permission read for one project/table
/// must NOT hold up live updates of another project or cross-replica HTTP long-polling relays.
#[tokio::test]
async fn slow_permission_read_does_not_block_other_projects_or_polling_relays() -> TestResult {
    let pubsub = Arc::new(LocalCacheBackend::new(512));
    let bus_a = RealtimeBus::with_pubsub(pubsub.clone());
    let bus_b = RealtimeBus::with_pubsub(pubsub);

    let project_a = Uuid::new_v4().to_string();
    let project_b = Uuid::new_v4().to_string();

    let mut provider_b = ControlledAuthProvider::new(vec![
        ("tok-limited", "user-limited", false),
        ("tok-owner", "user-owner", true),
    ]);
    provider_b.blocked_target = Some((project_a.clone(), "Incident".to_string()));
    let gate = Arc::clone(&provider_b.gate);
    let gate_opened = Arc::clone(&provider_b.gate_opened);
    let gate_entered = Arc::clone(&provider_b.gate_entered);

    let provider_a = Arc::new(ControlledAuthProvider::new(vec![
        ("tok-limited", "user-limited", false),
        ("tok-owner", "user-owner", true),
    ]));

    let server_a = RealtimeServerBuilder::new(
        provider_a,
        Arc::new(InMemoryPostmortemDocumentStore::default()),
        bus_a.clone(),
    )
    .start()
    .await?;
    let server_b = RealtimeServerBuilder::new(
        Arc::new(provider_b),
        Arc::new(InMemoryPostmortemDocumentStore::default()),
        bus_b,
    )
    .start()
    .await?;

    let (port_a, handle_a) = bind_server(server_a).await?;
    let (port_b, handle_b) = bind_server(server_b).await?;

    // Connect two WebSockets on replica B: limited user on project A Incidents, owner on project B Alerts.
    let mut ws_a = connect_ws(port_b, "tok-limited").await?;
    assert_eq!(
        join_room(
            &mut ws_a,
            1,
            client_events::LISTEN_TO_MODEL_EVENT,
            json!({
                "tenantId": project_a,
                "modelName": "Incident",
                "eventType": "Update",
                "modelType": "Database",
            }),
        )
        .await?,
        json!({ "outcome": "Joined" })
    );
    let mut ws_b = connect_ws(port_b, "tok-owner").await?;
    assert_eq!(
        join_room(
            &mut ws_b,
            2,
            client_events::LISTEN_TO_MODEL_EVENT,
            json!({
                "tenantId": project_b,
                "modelName": "Alert",
                "eventType": "Update",
                "modelType": "Database",
            }),
        )
        .await?,
        json!({ "outcome": "Joined" })
    );

    // Open an HTTP long-polling session on replica B.
    let http = reqwest::Client::new();
    let open_resp = http
        .get(format!(
            "http://127.0.0.1:{port_b}/realtime/socket/?EIO=4&transport=polling"
        ))
        .header("cookie", "user-token=tok-owner")
        .send()
        .await?;
    assert_eq!(open_resp.status(), 200);
    let open_body = open_resp.text().await?;
    let open_json: Value = serde_json::from_str(open_body.strip_prefix('0').ok_or("OPEN prefix")?)?;
    let polling_sid = open_json["sid"].as_str().ok_or("missing sid")?.to_string();

    // Publish Incident update on replica A -> replica B starts slow permission read and blocks at gate.
    let inc_1 = Uuid::new_v4().to_string();
    let inc_2 = Uuid::new_v4().to_string();
    bus_a
        .publish_cluster(&ClusterMessage::ModelEvents {
            origin: bus_a.node_id().to_string(),
            tenant_id: project_a.clone(),
            model_name: "Incident".to_string(),
            event_type: ModelEventType::Update,
            model_ids: vec![inc_1.clone()],
            owner_ids: HashMap::new(),
            readers_before: None,
        })
        .await?;
    tokio::time::timeout(Duration::from_secs(2), gate_entered.notified()).await?;

    // Queue a second Incident event while the first is still blocked (will coalesce/wait on project A's lane).
    bus_a
        .publish_cluster(&ClusterMessage::ModelEvents {
            origin: bus_a.node_id().to_string(),
            tenant_id: project_a.clone(),
            model_name: "Incident".to_string(),
            event_type: ModelEventType::Update,
            model_ids: vec![inc_2.clone()],
            owner_ids: HashMap::new(),
            readers_before: None,
        })
        .await?;

    // 1. While project A is blocked, project B Alert updates arrive IMMEDIATELY!
    let alert_id = Uuid::new_v4().to_string();
    let started = Instant::now();
    bus_a
        .publish_cluster(&ClusterMessage::ModelEvents {
            origin: bus_a.node_id().to_string(),
            tenant_id: project_b.clone(),
            model_name: "Alert".to_string(),
            event_type: ModelEventType::Update,
            model_ids: vec![alert_id.clone()],
            owner_ids: HashMap::new(),
            readers_before: None,
        })
        .await?;
    let alert_room = model_room_id(&project_b, "Alert", ModelEventType::Update);
    assert_eq!(
        wait_event(&mut ws_b, &alert_room, Duration::from_secs(1)).await?,
        json!({ "modelId": alert_id })
    );
    assert!(
        started.elapsed() < Duration::from_millis(800),
        "Alert waited too long behind blocked Incident read: {:?}",
        started.elapsed()
    );

    // 2. While project A is STILL blocked, an HTTP long-polling request hitting replica A for
    // replica B's polling session relays cleanly with 200 OK (not 400 Session ID unknown!).
    let relay_resp = http
        .post(format!(
            "http://127.0.0.1:{port_a}/realtime/socket/?EIO=4&transport=polling&sid={polling_sid}"
        ))
        .header("cookie", "user-token=tok-owner")
        .body("40")
        .send()
        .await?;
    assert_eq!(
        relay_resp.status(),
        200,
        "polling relay failed while project A was blocked: {}",
        relay_resp.text().await?
    );

    // Release project A's gate -> both blocked Incident updates finish delivering.
    gate_opened.store(true, Ordering::SeqCst);
    gate.notify_waiters();
    let inc_room = model_room_id(&project_a, "Incident", ModelEventType::Update);
    assert_eq!(
        wait_event(&mut ws_a, &inc_room, Duration::from_secs(2)).await?,
        json!({ "modelId": inc_1 })
    );
    assert_eq!(
        wait_event(&mut ws_a, &inc_room, Duration::from_secs(2)).await?,
        json!({ "modelId": inc_2 })
    );

    handle_a.abort();
    handle_b.abort();
    Ok(())
}

/// Regression for #21807: a hung permission read is abandoned after `delivery_decision_timeout`
/// so subsequent events on the same `(project, table, event_type)` lane still flow.
#[tokio::test]
async fn delivery_decision_timeout_abandons_hung_read_and_unblocks_lane() -> TestResult {
    let pubsub = Arc::new(LocalCacheBackend::new(128));
    let bus_pub = RealtimeBus::with_pubsub(pubsub.clone());
    let bus_srv = RealtimeBus::with_pubsub(pubsub);

    let mut provider = ControlledAuthProvider::new(vec![("tok-lim", "user-lim", false)]);
    provider.hang_first_for_model = Some("Incident".to_string());

    let server = RealtimeServerBuilder::new(
        Arc::new(provider),
        Arc::new(InMemoryPostmortemDocumentStore::default()),
        bus_srv,
    )
    .delivery_decision_timeout(Duration::from_millis(120))
    .start()
    .await?;
    let (port, handle) = bind_server(server).await?;

    let project = Uuid::new_v4().to_string();
    let mut ws = connect_ws(port, "tok-lim").await?;
    assert_eq!(
        join_room(
            &mut ws,
            1,
            client_events::LISTEN_TO_MODEL_EVENT,
            json!({
                "tenantId": project,
                "modelName": "Incident",
                "eventType": "Update",
                "modelType": "Database",
            }),
        )
        .await?,
        json!({ "outcome": "Joined" })
    );

    // Event 1 triggers the hung read and times out after 120ms.
    let first_id = Uuid::new_v4().to_string();
    bus_pub
        .publish_cluster(&ClusterMessage::ModelEvents {
            origin: bus_pub.node_id().to_string(),
            tenant_id: project.clone(),
            model_name: "Incident".to_string(),
            event_type: ModelEventType::Update,
            model_ids: vec![first_id],
            owner_ids: HashMap::new(),
            readers_before: None,
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(220)).await;

    // Event 2 runs next on the same lane and is delivered immediately.
    let second_id = Uuid::new_v4().to_string();
    bus_pub
        .publish_cluster(&ClusterMessage::ModelEvents {
            origin: bus_pub.node_id().to_string(),
            tenant_id: project.clone(),
            model_name: "Incident".to_string(),
            event_type: ModelEventType::Update,
            model_ids: vec![second_id.clone()],
            owner_ids: HashMap::new(),
            readers_before: None,
        })
        .await?;
    let room = model_room_id(&project, "Incident", ModelEventType::Update);
    assert_eq!(
        wait_event(&mut ws, &room, Duration::from_secs(2)).await?,
        json!({ "modelId": second_id })
    );

    handle.abort();
    Ok(())
}

/// Custom PubSubBackend letting tests inject `PubSubEvent::ResyncRequired` on demand.
#[derive(Debug, Default)]
struct InjectablePubSub {
    subscribers: Mutex<HashMap<String, Vec<mpsc::Sender<PubSubEvent>>>>,
}

impl InjectablePubSub {
    async fn send_resync(&self, channel: &str) {
        let targets: Vec<mpsc::Sender<PubSubEvent>> = self
            .subscribers
            .lock()
            .get(channel)
            .cloned()
            .unwrap_or_default();
        for tx in targets {
            let _ = tx.send(PubSubEvent::ResyncRequired).await;
        }
    }
}

#[async_trait]
impl PubSubBackend for InjectablePubSub {
    async fn publish(&self, channel: &str, message: String) -> Result<(), CacheError> {
        let targets: Vec<mpsc::Sender<PubSubEvent>> = self
            .subscribers
            .lock()
            .get(channel)
            .cloned()
            .unwrap_or_default();
        for tx in targets {
            let _ = tx.send(PubSubEvent::Message(message.clone())).await;
        }
        Ok(())
    }

    async fn subscribe(&self, channel: &str) -> Result<mpsc::Receiver<String>, CacheError> {
        let mut events = self.subscribe_events(channel).await?;
        let (tx, rx) = mpsc::channel(64);
        tokio::spawn(async move {
            while let Some(ev) = events.recv().await {
                if let PubSubEvent::Message(msg) = ev {
                    if tx.send(msg).await.is_err() {
                        break;
                    }
                }
            }
        });
        Ok(rx)
    }

    async fn subscribe_events(
        &self,
        channel: &str,
    ) -> Result<mpsc::Receiver<PubSubEvent>, CacheError> {
        let (tx, rx) = mpsc::channel(64);
        self.subscribers
            .lock()
            .entry(channel.to_string())
            .or_default()
            .push(tx);
        Ok(rx)
    }
}

/// Regression for #21807: when the cluster pub/sub subscription reports `ResyncRequired`
/// (dropped messages or reconnect), every listening page (model room, record room, project usage
/// room, and postmortem room) is told to read again / given the latest document state.
#[tokio::test]
async fn cluster_resync_required_notifies_all_listening_rooms() -> TestResult {
    let pubsub = Arc::new(InjectablePubSub::default());
    let bus = RealtimeBus::with_pubsub(pubsub.clone());
    let pm_store = Arc::new(InMemoryPostmortemDocumentStore::default());
    let provider = Arc::new(ControlledAuthProvider::new(vec![("tok-1", "user-1", true)]));
    let server = RealtimeServerBuilder::new(provider, pm_store.clone(), bus)
        .start()
        .await?;
    let (port, handle) = bind_server(server).await?;

    let project = Uuid::new_v4().to_string();
    let rec_id = Uuid::new_v4().to_string();
    let inc_id = Uuid::new_v4().to_string();
    pm_store.set_incident(&inc_id, Some("Initial note"));

    let mut ws = connect_ws(port, "tok-1").await?;
    assert_eq!(
        join_room(
            &mut ws,
            1,
            client_events::LISTEN_TO_MODEL_EVENT,
            json!({
                "tenantId": project,
                "modelName": "Incident",
                "eventType": "Update",
                "modelType": "Database",
            }),
        )
        .await?,
        json!({ "outcome": "Joined" })
    );
    assert_eq!(
        join_room(
            &mut ws,
            2,
            client_events::LISTEN_TO_MODEL_EVENT,
            json!({
                "tenantId": project,
                "modelName": "Alert",
                "eventType": "Update",
                "modelId": rec_id,
                "modelType": "Database",
            }),
        )
        .await?,
        json!({ "outcome": "Joined" })
    );
    assert_eq!(
        join_room(
            &mut ws,
            3,
            client_events::LISTEN_TO_PROJECT_USAGE,
            json!({ "tenantId": project }),
        )
        .await?,
        json!({ "outcome": "Joined" })
    );
    let pm_join = join_room(
        &mut ws,
        4,
        client_events::JOIN_POSTMORTEM_DOCUMENT,
        json!({ "tenantId": project, "incidentId": inc_id, "stateVector": "" }),
    )
    .await?;
    assert_eq!(pm_join["isJoined"], json!(true));

    // Trigger PubSubEvent::ResyncRequired on REALTIME_CLUSTER_CHANNEL.
    pubsub.send_resync(REALTIME_CLUSTER_CHANNEL).await;

    let expected_rooms = HashSet::from([
        model_room_id(&project, "Incident", ModelEventType::Update),
        record_room_id(&project, "Alert", &rec_id),
        project_usage_room_id(&project),
        postmortem_document_room_id(&project, &inc_id),
    ]);
    let mut heard: HashMap<String, Value> = HashMap::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while heard.len() < expected_rooms.len() && tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let Ok(Some(Ok(Message::Text(text)))) = tokio::time::timeout(remaining, ws.next()).await
        else {
            break;
        };
        if text == "2" {
            ws.send(Message::Text("3".into())).await?;
            continue;
        }
        if let Some(body) = text.strip_prefix("42") {
            let parsed: Vec<Value> = serde_json::from_str(body)?;
            if let Some(room) = parsed.first().and_then(Value::as_str) {
                if expected_rooms.contains(room) {
                    heard.insert(
                        room.to_string(),
                        parsed.get(1).cloned().unwrap_or(Value::Null),
                    );
                }
            }
        }
    }

    assert_eq!(
        heard.get(&model_room_id(&project, "Incident", ModelEventType::Update)),
        Some(&json!({ "modelId": "" }))
    );
    assert_eq!(
        heard.get(&record_room_id(&project, "Alert", &rec_id)),
        Some(&json!({ "modelId": rec_id }))
    );
    assert_eq!(
        heard.get(&project_usage_room_id(&project)),
        Some(&json!({}))
    );
    let pm_ev = heard
        .get(&postmortem_document_room_id(&project, &inc_id))
        .ok_or("missing postmortem resync update")?;
    assert_eq!(pm_ev["kind"], json!("Update"));
    assert!(
        pm_ev["update"].as_str().is_some_and(|u| !u.is_empty()),
        "expected non-empty Yjs update in postmortem resync: {pm_ev}"
    );

    handle.abort();
    Ok(())
}
