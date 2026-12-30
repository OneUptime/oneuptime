//! An incident's postmortem note and the document it is written in together, whoever writes
//! which, over a real PostgreSQL: a note written back is an update of the incident like any
//! other (#16836), one written elsewhere reaches the pages editing the document (#16835), and
//! what the workers settle is told as what the server settles is.

use crate::postmortem_realtime_flow::{
    connect_and_handshake, join_postmortem, recv_socket_packet, send_event, spawn_server,
    LocalPubSub, TestResult, TokenAuthProvider, WsStream, BOB,
};
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use futures::StreamExt as _;
use ou_db_pg::{
    find_table, DbError, HookContext, InteractionProps, ModelHooks, OnUpdate, PgHookRegistry,
    PgRow, PgService, PgServiceConfig, RecordingAuditEmitter, SqlxPgExecutor, UpdateBy,
    WriteSource,
};
use ou_realtime::*;
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;
use yrs::updates::decoder::Decode as _;
use yrs::{Doc, ReadTxn as _, Transact as _, Update};

type Failure = Box<dyn std::error::Error>;

const NOTE: &str = "Disk full.";

/// The incident's updates, as its hooks see them, refused while the test says so.
#[derive(Debug, Default)]
struct IncidentHooks {
    updates: Mutex<Vec<UpdateBy>>,
    refuses: Mutex<bool>,
}

#[async_trait]
impl ModelHooks for IncidentHooks {
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if *self.refuses.lock() {
            return Err(DbError::BadData("not now".to_string()));
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.updates.lock().push(on_update.update_by.clone());
        Ok(())
    }
}

#[derive(Debug, Default)]
struct Feeds(Mutex<Vec<PostmortemFeedCreated>>);

#[async_trait]
impl PostmortemFeedNotifier for Feeds {
    async fn on_feed_created(&self, event: &PostmortemFeedCreated) -> Result<(), String> {
        self.0.lock().push(event.clone());
        // Told of it or not, the session is closed.
        Err("the workspace is not reachable".to_string())
    }
}

/// An incident with a postmortem note, in a database of its own.
struct Incident {
    _database: TestPgDatabase,
    pool: PgPool,
    project: String,
    id: String,
    author: String,
}

impl Incident {
    /// `None` where the tests run without PostgreSQL.
    async fn create() -> Result<Option<Self>, Failure> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let [project, id, author, state, severity] = [(); 5].map(|()| Uuid::new_v4().to_string());
        let statements = [
            format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{project}', 1, 'Acme', 'acme')"),
            format!("INSERT INTO \"User\" (_id, version, email, name, slug) VALUES ('{author}', 1, 'author@example.com', 'Author', 'author')"),
            format!("INSERT INTO \"IncidentState\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{state}', 1, '{project}', 'Open', 'open', '#ff0000', 1)"),
            format!("INSERT INTO \"IncidentSeverity\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{severity}', 1, '{project}', 'Sev1', 'sev1', '#ff0000', 1)"),
            format!("INSERT INTO \"Incident\" (_id, version, \"projectId\", title, slug, \"currentIncidentStateId\", \"incidentSeverityId\", \"incidentNumber\", \"postmortemNote\") VALUES ('{id}', 1, '{project}', 'Down', 'down', '{state}', '{severity}', 42, '{NOTE}')"),
        ];
        for sql in statements {
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .execute(&pool)
                .await?;
        }
        Ok(Some(Self {
            _database: database,
            pool,
            project,
            id,
            author,
        }))
    }

    async fn note(&self) -> Result<(Option<String>, Option<Uuid>), sqlx::Error> {
        sqlx::query_as(
            "SELECT \"postmortemNote\", \"lastModifiedByUserId\" FROM \"Incident\" WHERE _id = $1::uuid",
        )
        .bind(&self.id)
        .fetch_one(&self.pool)
        .await
    }

    async fn is_write_back_pending(&self) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT \"isWriteBackPending\" FROM \"IncidentPostmortemDocument\" WHERE \"incidentId\" = $1::uuid",
        )
        .bind(&self.id)
        .fetch_one(&self.pool)
        .await
    }

    /// The postmortem as it is, opened to write it.
    async fn open(&self, store: &PgPostmortemDocumentStore) -> Result<Doc, Failure> {
        let (state, _) = store.open_document(&self.project, &self.id, &[]).await?;
        let document = Doc::new();
        let state = Update::decode_v1(&STANDARD.decode(state)?)?;
        document.transact_mut().apply_update(state)?;
        Ok(document)
    }

    /// An uploaded picture, private as every upload is: its row, and how a text shows it.
    async fn upload(&self, name: &str) -> Result<(Uuid, String), sqlx::Error> {
        let (id, token) = (Uuid::new_v4(), Uuid::new_v4().simple().to_string());
        sqlx::query(
            r#"INSERT INTO "File" ("_id", "version", "projectId", "file", "name", "fileType",
                "slug", "isPublic", "imageAccessToken")
               VALUES ($1, 1, $2::uuid, '\x89504e47'::bytea, $3, 'image/png', $4, false, $4)"#,
        )
        .bind(id)
        .bind(&self.project)
        .bind(name)
        .bind(&token)
        .execute(&self.pool)
        .await?;
        let address = format!("https://oneuptime.example.com/file/image/access-token/{token}");
        Ok((id, format!("![{name}]({address}#width=420)")))
    }

    /// Whom the uploaded `picture` opens to, but for its uploader: the readers of these records,
    /// while they show it, and whether everyone.
    async fn opens_to(&self, picture: Uuid) -> Result<(Vec<(String, Uuid)>, bool), sqlx::Error> {
        let shown = sqlx::query_as(
            r#"SELECT "recordTableName"::text, "recordId" FROM "ShownImage"
               WHERE "fileId" = $1 ORDER BY "recordTableName""#,
        )
        .bind(picture)
        .fetch_all(&self.pool)
        .await?;
        let is_public = sqlx::query_scalar(r#"SELECT "isPublic" FROM "File" WHERE "_id" = $1"#)
            .bind(picture)
            .fetch_one(&self.pool)
            .await?;
        Ok((shown, is_public))
    }

    /// The author writes `markdown` in `document`.
    async fn edit(
        &self,
        store: &PgPostmortemDocumentStore,
        document: &Doc,
        markdown: &str,
    ) -> TestResult {
        let before = document.transact().state_vector();
        apply_markdown_to_ydoc(document, markdown);
        let edit = document.transact().encode_state_as_update_v1(&before);
        let author = Some(self.author.as_str());
        let changed = store
            .apply_update(&self.project, &self.id, &edit, author)
            .await?;
        assert!(changed);
        Ok(())
    }

    /// A page of `server` editing the postmortem, listening to what settling it may change.
    async fn page(&self, server: &Arc<RealtimeServer>) -> Result<(WsStream, Doc), Failure> {
        let (port, _serving) = spawn_server(server.clone()).await?;
        let mut page = connect_and_handshake(port, BOB).await?;
        let (document, _) = join_postmortem(&mut page, 1, &self.project, &self.id, &[]).await?;
        for (ack_id, (model_name, event_type)) in (2..).zip([
            ("Incident", "Update"),
            ("IncidentPostmortemVersion", "Create"),
            ("IncidentFeed", "Create"),
        ]) {
            let room = json!({
                "modelName": model_name,
                "modelType": "Database",
                "eventType": event_type,
                "tenantId": self.project,
            });
            let event = client_events::LISTEN_TO_MODEL_EVENT;
            send_event(&mut page, Some(ack_id), event, room).await?;
            let answer = recv_socket_packet(&mut page).await?;
            assert!(matches!(answer, SocketPacket::Ack { .. }), "{answer:?}");
        }
        Ok((page, document))
    }
}

/// What a page hears of `count` changes, by the room each came to, and then nothing more.
async fn heard(page: &mut WsStream, count: usize) -> Result<Vec<(String, Value)>, Failure> {
    let mut heard = Vec::new();
    while heard.len() < count {
        match recv_socket_packet(page).await? {
            SocketPacket::Event { event, args, .. } => heard.push((event, args[0].clone())),
            other => return Err(format!("unexpected: {other:?}").into()),
        }
    }
    let more = tokio::time::timeout(Duration::from_millis(300), page.next()).await;
    assert!(more.is_err(), "heard more than {heard:?}: {more:?}");
    heard.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(heard)
}

/// A service whose writes the pages on `bus` hear of, as OneUptime's do.
fn service(
    pool: &PgPool,
    bus: &RealtimeBus,
    hooks: &Arc<IncidentHooks>,
    audit: &Arc<RecordingAuditEmitter>,
) -> Result<Arc<PgService>, Failure> {
    let mut registry = PgHookRegistry::new();
    registry.register("Incident", hooks.clone())?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            audit_emitter: Some(audit.clone()),
            realtime_emitter: Some(Arc::new(RealtimeModelEventEmitter::new(bus))),
            ..PgServiceConfig::default()
        },
    )))
}

/// A write-back is an update of the incident by whoever edited last, as Node's is: its hooks run,
/// it is in the audit log, and the pages showing the incident hear of it - once.
#[tokio::test]
async fn a_note_written_back_is_an_update_of_the_incident_by_its_last_editor() -> TestResult {
    let Some(incident) = Incident::create().await? else {
        return Ok(());
    };
    let bus = RealtimeBus::in_memory();
    let (hooks, audit) = (Arc::default(), Arc::default());
    let service = service(&incident.pool, &bus, &hooks, &audit)?;
    let store =
        Arc::new(PgPostmortemDocumentStore::new(incident.pool.clone()).with_pg_service(service));
    let provider = Arc::new(TokenAuthProvider);
    let server = RealtimeServerBuilder::new(provider, store.clone(), bus)
        .start()
        .await?;
    let (mut page, document) = incident.page(&server).await?;

    let written = "Disk full.\n\nCleared the logs.";
    incident.edit(&store, &document, written).await?;
    let written_back = server.write_back_postmortem(&incident.id).await?;
    assert!(written_back.is_note_written);

    let updates = hooks.updates.lock().clone();
    assert_eq!(updates.len(), 1);
    assert_eq!(
        Value::Object(updates[0].data.clone())["postmortemNote"],
        json!(written)
    );
    let props = &updates[0].props;
    // Marked, so that it is not merged into the document it came from.
    assert_eq!(props.write_source, Some(WriteSource::PostmortemEditor));
    assert_eq!(props.tenant_id.as_ref(), Some(&incident.project));
    assert_eq!(props.user_id.as_ref(), Some(&incident.author));
    let author = Uuid::parse_str(&incident.author)?;
    assert_eq!(
        incident.note().await?,
        (Some(written.to_string()), Some(author))
    );
    let audited = audit.updates();
    assert_eq!(audited.len(), 1);
    assert_eq!(audited[0].event.user_id.as_ref(), Some(&incident.author));
    assert_eq!(audited[0].before["postmortemNote"], json!(NOTE));
    assert_eq!(audited[0].after["postmortemNote"], json!(written));

    let updated = model_room_id(&incident.project, "Incident", ModelEventType::Update);
    let events = heard(&mut page, 1).await?;
    assert_eq!(events[0].0, updated);
    assert_eq!(events[0].1["modelId"], json!(incident.id));

    // Nothing edited since: nothing written, and nobody is told anything.
    let written_back = server.write_back_postmortem(&incident.id).await?;
    assert!(!written_back.is_note_written);
    assert_eq!(hooks.updates.lock().len(), 1);
    assert!(heard(&mut page, 0).await?.is_empty());
    Ok(())
}

/// Refused by the incident's hooks - its postmortem is approved, say - or failed, the note stays
/// as it was, and the edits wait for the next write-back.
#[tokio::test]
async fn edits_whose_write_back_is_refused_are_written_by_a_later_one() -> TestResult {
    let Some(incident) = Incident::create().await? else {
        return Ok(());
    };
    let hooks: Arc<IncidentHooks> = Arc::default();
    let bus = RealtimeBus::in_memory();
    let service = service(&incident.pool, &bus, &hooks, &Arc::default())?;
    let store = PgPostmortemDocumentStore::new(incident.pool.clone()).with_pg_service(service);
    let document = incident.open(&store).await?;
    let written = "Disk full.\n\nCleared the logs.";
    incident.edit(&store, &document, written).await?;

    *hooks.refuses.lock() = true;
    let refused = store.write_back(&incident.id).await;
    assert_eq!(refused.err(), Some(PostmortemDocumentRefusal::Failed));
    assert_eq!(incident.note().await?, (Some(NOTE.to_string()), None));
    assert!(incident.is_write_back_pending().await?);

    *hooks.refuses.lock() = false;
    assert!(store.write_back(&incident.id).await?.is_note_written);
    assert_eq!(incident.note().await?.0.as_deref(), Some(written));
    assert!(!incident.is_write_back_pending().await?);
    Ok(())
}

/// A note the API, a template or OneUptime AI writes shows in the postmortem at once, on every
/// server's pages: those of the server it was written on, and those of the others.
#[tokio::test]
async fn a_note_written_elsewhere_reaches_the_pages_editing_the_postmortem() -> TestResult {
    let Some(incident) = Incident::create().await? else {
        return Ok(());
    };
    let store = PgPostmortemDocumentStore::new(incident.pool.clone());
    let pubsub = Arc::new(LocalPubSub::default());
    let (here, elsewhere) = (
        RealtimeBus::with_pubsub(pubsub.clone()),
        RealtimeBus::with_pubsub(pubsub),
    );
    // Nobody opened the postmortem yet: its document will be made from the note.
    let publish = |note: &'static str| {
        publish_external_postmortem_change(&store, &here, &incident.project, &incident.id, note)
    };
    assert!(!publish("Disk full again.").await?);

    let mut pages = Vec::new();
    for bus in [&here, &elsewhere] {
        let store = Arc::new(store.clone());
        let provider = Arc::new(TokenAuthProvider);
        let server = RealtimeServerBuilder::new(provider, store, bus.clone())
            .start()
            .await?;
        let page = incident.page(&server).await?;
        pages.push((server, page));
    }

    let written = "Disk full.\n\n## Impact\n\nCheckout was down.";
    assert!(publish(written).await?);
    let room = postmortem_document_room_id(&incident.project, &incident.id);
    for (_, (page, document)) in &mut pages {
        let events = heard(page, 1).await?;
        assert_eq!(events[0].0, room);
        let event: PostmortemDocumentEvent = serde_json::from_value(events[0].1.clone())?;
        assert_eq!(event.kind, PostmortemDocumentEventKind::Update);
        let update = Update::decode_v1(&STANDARD.decode(event.update)?)?;
        document.transact_mut().apply_update(update)?;
        assert_eq!(ydoc_to_markdown(document), written);
    }

    // What the document says already is no news.
    assert!(!publish(written).await?);
    for (_, (page, _)) in &mut pages {
        assert!(heard(page, 0).await?.is_empty());
    }
    Ok(())
}

/// The workers settle what a server that went away left: the pages hear of the incident, its
/// postmortem's version and its feed entry as they do from a server, each once, whether or not
/// the incident's own hooks tell of the first, and the feed's entry goes on to the workspace.
#[tokio::test]
async fn what_the_workers_settle_is_told_as_what_a_server_settles() -> TestResult {
    for through_hooks in [true, false] {
        let Some(incident) = Incident::create().await? else {
            return Ok(());
        };
        let pubsub = Arc::new(LocalPubSub::default());
        let servers_bus = RealtimeBus::with_pubsub(pubsub.clone());
        let workers_bus = RealtimeBus::with_pubsub(pubsub);
        let feeds = Arc::new(Feeds::default());
        let hooks: Arc<IncidentHooks> = Arc::default();
        let mut store =
            PgPostmortemDocumentStore::new(incident.pool.clone()).with_feed_notifier(feeds.clone());
        if through_hooks {
            let service = service(&incident.pool, &workers_bus, &hooks, &Arc::default())?;
            store = store.with_pg_service(service);
        }
        assert_eq!(store.announces_note_writes(), through_hooks);
        let provider = Arc::new(TokenAuthProvider);
        let server = RealtimeServerBuilder::new(provider, Arc::new(store.clone()), servers_bus)
            .start()
            .await?;
        let (mut page, document) = incident.page(&server).await?;

        let written = "Disk full.\n\nCleared the logs.";
        incident.edit(&store, &document, written).await?;
        // Written elsewhere too, and not merged yet: the workers' write-back merges it in.
        sqlx::query("UPDATE \"Incident\" SET \"postmortemNote\" = $2 WHERE _id = $1::uuid")
            .bind(&incident.id)
            .bind("Disk full.\n\n## Impact\n\nCheckout was down.")
            .execute(&incident.pool)
            .await?;
        let idle_before = Utc::now() + chrono::Duration::seconds(60);
        let settled = store.settle(&incident.id, idle_before).await?;
        publish_postmortem_settle_effects(&store, &workers_bus, &incident.id, &settled).await;

        let note = incident.note().await?.0.unwrap_or_default();
        assert!(note.contains("Cleared the logs."), "{note}");
        assert!(note.contains("Checkout was down."), "{note}");
        assert_eq!(hooks.updates.lock().len(), usize::from(through_hooks));
        let events = heard(&mut page, 4).await?;
        let mut expected = [
            (
                model_room_id(&incident.project, "Incident", ModelEventType::Update),
                Some(incident.id.clone()),
            ),
            (
                model_room_id(
                    &incident.project,
                    "IncidentPostmortemVersion",
                    ModelEventType::Create,
                ),
                settled.version_id.clone(),
            ),
            (
                model_room_id(&incident.project, "IncidentFeed", ModelEventType::Create),
                settled.feed_id.clone(),
            ),
            (
                postmortem_document_room_id(&incident.project, &incident.id),
                None,
            ),
        ];
        expected.sort();
        let told: Vec<(String, Option<String>)> = events
            .into_iter()
            .map(|(room, event)| (room, event["modelId"].as_str().map(str::to_string)))
            .collect();
        assert_eq!(told, expected);

        let told = feeds.0.lock().clone();
        assert_eq!(told.len(), 1);
        assert_eq!(Some(&told[0].feed_id), settled.feed_id.as_ref());
        assert_eq!(told[0].project_id, incident.project);
        assert_eq!(told[0].incident_id, incident.id);
        assert_eq!(told[0].user_id.as_ref(), Some(&incident.author));
        assert!(told[0].feed_markdown.contains("Postmortem Note updated"));
    }
    Ok(())
}

/// A picture in a postmortem opens for whoever may read the postmortem, and nobody else: once it
/// is written back, for those who may read the incident, and for everyone only while the
/// postmortem is on the status page. The version a session leaves opens its pictures to those who
/// may read it, also once the postmortem has lost them.
#[tokio::test]
async fn a_picture_opens_for_whoever_may_read_the_postmortem_it_is_in() -> TestResult {
    let Some(incident) = Incident::create().await? else {
        return Ok(());
    };
    let bus = RealtimeBus::in_memory();
    let service = service(&incident.pool, &bus, &Arc::default(), &Arc::default())?;
    let store =
        PgPostmortemDocumentStore::new(incident.pool.clone()).with_pg_service(service.clone());
    let document = incident.open(&store).await?;
    let incident_id = Uuid::parse_str(&incident.id)?;
    let by_incident = vec![("Incident".to_string(), incident_id)];

    let (graph, shows_graph) = incident.upload("graph.png").await?;
    let written = format!("Disk full.\n\n{shows_graph}");
    incident.edit(&store, &document, &written).await?;
    // Not in the note yet: its uploader's alone.
    assert_eq!(incident.opens_to(graph).await?, (Vec::new(), false));
    store.write_back(&incident.id).await?;
    assert_eq!(incident.note().await?.0.as_ref(), Some(&written));
    let is_open = (by_incident.clone(), false);
    assert_eq!(incident.opens_to(graph).await?, is_open);

    let incidents = find_table("Incident").ok_or("no incidents")?;
    for (is_visible, is_shown, is_private, is_public) in [
        (true, false, false, false),
        (false, true, false, false),
        (true, true, true, false),
        (true, true, false, true),
        (true, false, false, false),
        (true, true, false, true),
    ] {
        let publishing = PgRow::from_iter([
            ("isVisibleOnStatusPage".to_string(), json!(is_visible)),
            ("showPostmortemOnStatusPage".to_string(), json!(is_shown)),
            ("isPrivate".to_string(), json!(is_private)),
        ]);
        let case = format!("{publishing:?}");
        let props = InteractionProps::root();
        service
            .update_one_by_id(incidents, incident_id, publishing, None, &props)
            .await?;
        let is_open = (by_incident.clone(), is_public);
        assert_eq!(incident.opens_to(graph).await?, is_open, "{case}");
    }

    // Published, another picture in its place: that one is opened, and the first is private again.
    let (table, shows_table) = incident.upload("table.png").await?;
    let written = format!("Disk full.\n\n{shows_table}");
    incident.edit(&store, &document, &written).await?;
    let idle_before = Utc::now() + chrono::Duration::seconds(60);
    let settled = store.settle(&incident.id, idle_before).await?;
    assert_eq!(incident.opens_to(graph).await?, (by_incident, false));
    let version = settled.version_id.ok_or("no version was kept")?;
    let by_both = vec![
        ("Incident".to_string(), incident_id),
        (
            "IncidentPostmortemVersion".to_string(),
            Uuid::parse_str(&version)?,
        ),
    ];
    assert_eq!(incident.opens_to(table).await?, (by_both.clone(), true));

    // Taken out of the postmortem, it stays in the version, for those who may read that.
    incident.edit(&store, &document, "Disk full.").await?;
    store.write_back(&incident.id).await?;
    assert_eq!(incident.opens_to(table).await?, (by_both, false));
    Ok(())
}
