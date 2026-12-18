//! The live updates connections the server refuses and takes are counted
//! where OneUptime Health reads them (#14998, the Node release's
//! `RealtimeConnectionErrors` and `RealtimeTransports`, #12776, #12976):
//! each refusal by why, as engine.io's `connection_error` says it, and each
//! connection by the transport it opened on, and its upgrade.

use async_trait::async_trait;
use futures::SinkExt as _;
use futures::StreamExt as _;
use http::HeaderValue;
use ou_admin::realtime_connections::{
    read_realtime_connections, RealtimeConnectionCounts, RealtimeConnectionErrorKind,
    RealtimeConnectionsKeys,
};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_realtime::*;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Lets in every page: these tests are of what is counted.
#[derive(Debug)]
struct OpenDoor;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

#[async_trait]
impl RealtimeAuthProvider for OpenDoor {
    async fn authenticate_join(
        &self,
        _creds: &HandshakeCredentials,
        _tenant_id: &str,
        _model_name: Option<&str>,
    ) -> Result<HandshakeAuthResult, AuthProviderError> {
        Ok(HandshakeAuthResult::Allowed {
            session: RealtimeSocketSession {
                user_id: "someone".to_string(),
                is_master_admin: false,
                session_id: None,
                issued_at_ms: now_ms() - 1_000,
                expires_at_ms: now_ms() + 3_600_000,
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
        Ok(Some(RealtimeReader::new(
            RealtimeReaders::key_for(identity, project_id),
            identity.clone(),
            project_id.to_string(),
            false,
            Vec::new(),
        )))
    }

    async fn reads_every_record(&self, _reader: &RealtimeReader, _model_name: &str) -> bool {
        true
    }

    async fn get_readable_ids(
        &self,
        _reader: &RealtimeReader,
        _model_name: &str,
        model_ids: &[String],
        _include_deleted: bool,
    ) -> Result<Vec<String>, AuthProviderError> {
        Ok(model_ids.to_vec())
    }
}

async fn websocket(port: u16, query: &str) -> Result<Ws, Box<dyn std::error::Error>> {
    let url =
        format!("ws://127.0.0.1:{port}{REALTIME_SOCKET_PATH}?EIO=4&transport=websocket{query}");
    let mut request = url.into_client_request()?;
    request.headers_mut().insert(
        http::header::COOKIE,
        HeaderValue::from_static("user-token=someone"),
    );
    let (ws, _) = tokio_tungstenite::connect_async(request).await?;
    Ok(ws)
}

/// The next text frame.
async fn next_text(ws: &mut Ws) -> Result<String, Box<dyn std::error::Error>> {
    for _ in 0..100 {
        match tokio::time::timeout(Duration::from_secs(5), ws.next()).await? {
            Some(Ok(Message::Text(text))) => return Ok(text.to_string()),
            Some(Ok(_)) => {}
            _ => return Err("the WebSocket closed".into()),
        }
    }
    Err("no text came".into())
}

/// A page connects on long-polling and upgrades, another on a WebSocket; a
/// proxy drops a WebSocket's Upgrade header, a poll asks for a session no
/// App server holds, and one names a transport there is none of. Each is
/// counted, in the Node release's keys, and OneUptime Health reads them back.
#[tokio::test]
async fn each_connection_refused_and_taken_is_counted_where_health_reads_it() -> TestResult {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let keys = RealtimeConnectionsKeys::prefixed(&format!("ou-realtime-test:{}:", Uuid::new_v4()));
    let counts = Arc::new(
        RealtimeConnectionCounts::new(Arc::clone(&valkey))
            .with_keys(keys.clone())
            .with_flush_every(Duration::from_millis(50)),
    );
    let server = RealtimeServerBuilder::new(
        Arc::new(OpenDoor),
        Arc::new(InMemoryPostmortemDocumentStore::default()),
        RealtimeBus::in_memory(),
    )
    .connection_counts(Arc::clone(&counts))
    .start()
    .await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let router = server.router();
    let serving = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let base = format!("http://127.0.0.1:{port}{REALTIME_SOCKET_PATH}");
    let http = reqwest::Client::new();

    // A page on long-polling connects, then moves to a WebSocket.
    let open = http
        .get(format!("{base}?EIO=4&transport=polling"))
        .send()
        .await?
        .text()
        .await?;
    let EnginePacket::Open(open) = EnginePacket::decode(&open)? else {
        return Err("expected an open".into());
    };
    let sid = open.sid;
    let posted = http
        .post(format!("{base}?EIO=4&transport=polling&sid={sid}"))
        .body("40")
        .send()
        .await?;
    assert_eq!(posted.status(), reqwest::StatusCode::OK);
    let mut upgraded = websocket(port, &format!("&sid={sid}")).await?;
    upgraded.send(Message::Text("2probe".into())).await?;
    assert_eq!(next_text(&mut upgraded).await?, "3probe");
    upgraded.send(Message::Text("5".into())).await?;

    // A page on a WebSocket from the start connects.
    let mut direct = websocket(port, "").await?;
    assert!(next_text(&mut direct).await?.starts_with('0'));
    direct.send(Message::Text("40".into())).await?;
    assert!(next_text(&mut direct).await?.starts_with("40"));

    // A WebSocket request whose Upgrade header a proxy dropped.
    let dropped = http
        .get(format!("{base}?EIO=4&transport=websocket"))
        .send()
        .await?;
    assert_eq!(dropped.status(), reqwest::StatusCode::BAD_REQUEST);
    // A poll for a session no App server holds, twice.
    for _ in 0..2 {
        let unknown = http
            .get(format!("{base}?EIO=4&transport=polling&sid=nobody"))
            .send()
            .await?;
        assert_eq!(unknown.text().await?, "Session ID unknown");
    }
    // A transport there is none of.
    let transport = http
        .get(format!("{base}?EIO=4&transport=flash"))
        .send()
        .await?;
    assert_eq!(transport.text().await?, "Transport unknown");

    // Health reads what every App server counted, this one's written first.
    let mut read = read_realtime_connections(&valkey, &keys, chrono::Utc::now()).await?;
    for _ in 0..100 {
        if read.transports.upgraded > 0 && read.transports.websocket > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        counts.flush().await;
        read = read_realtime_connections(&valkey, &keys, chrono::Utc::now()).await?;
    }
    assert_eq!(read.errors.total, 4, "{:?}", read.errors);
    assert_eq!(
        read.errors
            .by_kind
            .get(&RealtimeConnectionErrorKind::UpgradeNotForwarded),
        Some(&1)
    );
    assert_eq!(
        read.errors
            .by_kind
            .get(&RealtimeConnectionErrorKind::UnknownSession),
        Some(&2)
    );
    assert_eq!(
        read.errors
            .by_kind
            .get(&RealtimeConnectionErrorKind::UnknownTransport),
        Some(&1)
    );
    assert_eq!(
        (
            read.transports.polling,
            read.transports.websocket,
            read.transports.upgraded
        ),
        (1, 1, 1),
        "{:?}",
        read.transports
    );
    assert!(read.transports.counting_since.is_some());
    assert_eq!(read.transports.counted_hours, 0);

    let _ = upgraded.close(None).await;
    let _ = direct.close(None).await;
    serving.abort();
    let at = chrono::Utc::now().timestamp_millis();
    valkey.delete(&keys.errors_window(at)).await?;
    valkey.delete(&keys.transports_window(at)).await?;
    valkey.delete(&keys.since).await?;
    Ok(())
}
