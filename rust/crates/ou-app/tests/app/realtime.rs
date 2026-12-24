//! The live updates' socket: served only when it hears the other servers.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_app::features::Composition;
use ou_app::probes::ClickHouseInserts;
use ou_app::realtime::{self, AnalyticsRealtimeAccessAdapter, AuthSessionLengthsAdapter};
use ou_app::workers;
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::session_length::{
    SessionLengthRule as AuthSessionLengthRule, SessionLengthSource as AuthSessionLengthSource,
    SessionLengths as AuthSessionLengths,
};
use ou_auth::AuthError;
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_cache::CacheBackend;
use ou_db_ch::{IngestBuffer, WalRecord};
use ou_db_pg::workspace_messaging::{
    record_created_follow_up_key, WorkspaceEventType, WorkspaceRecord, RECORD_FOLLOW_UP_QUEUE,
};
use ou_db_pg::{find_table, InteractionProps, UserPermission, UserTenantAccessPermission};
use ou_realtime::{
    apply_markdown_to_ydoc, create_ydoc_from_state, encode_ydoc_state, ydoc_to_markdown,
    AnalyticsRealtimeAccess, ClusterMessage, ModelEventType, PgPostmortemDocumentStore,
    PostmortemDocumentStore, RealtimeBus, SessionLengthRule, SessionLengths, SessionLengthsSource,
};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::support::{
    compose, composition, get, image, master_admin_cookie, mounted, on_a_stack_of_its_own,
    post_json, request, send, signing_key, Deaf, Services, TestResult, LIMIT,
};

#[tokio::test]
async fn a_socket_that_cannot_hear_the_other_servers_is_not_served() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let composition = composition(&services, &[]).await?;
    let key = signing_key();
    let auth = Arc::new(PgAuthResolver::with_signing_key(
        composition.datastores.postgres.clone(),
        PgAuthSettings::default(),
        key.active_key().to_string(),
    ));
    let deaf = RealtimeBus::with_pubsub(Arc::new(Deaf));
    let Err(refused) = realtime::router(&composition, &key, &auth, deaf).await else {
        return Err("a socket that cannot hear the other servers was served".into());
    };
    assert!(
        refused.starts_with("the live updates other servers send cannot be heard: "),
        "{refused}"
    );
    Ok(())
}

#[derive(Debug)]
struct StubAuthLengths {
    answer: Result<Option<AuthSessionLengths>, String>,
    forgotten: AtomicUsize,
}

#[async_trait]
impl AuthSessionLengthSource for StubAuthLengths {
    async fn user_session_lengths(&self) -> Result<Option<AuthSessionLengths>, AuthError> {
        self.answer.clone().map_err(AuthError::Internal)
    }

    fn forget_user_session_lengths(&self) {
        self.forgotten.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn auth_session_lengths_adapter_converts_minutes_to_ms_and_forwards_forgets() -> TestResult {
    let source = Arc::new(StubAuthLengths {
        answer: Ok(Some(AuthSessionLengths {
            standard: AuthSessionLengthRule {
                length_in_minutes: Some(60),
                idle_timeout_in_minutes: Some(15),
            },
            sso: AuthSessionLengthRule {
                length_in_minutes: Some(120),
                idle_timeout_in_minutes: None,
            },
        })),
        forgotten: AtomicUsize::new(0),
    });
    let adapter =
        AuthSessionLengthsAdapter(Arc::clone(&source) as Arc<dyn AuthSessionLengthSource>);
    assert_eq!(
        adapter.session_lengths().await?,
        Some(SessionLengths {
            standard: SessionLengthRule {
                length_ms: Some(60 * 60_000),
                idle_timeout_ms: Some(15 * 60_000),
            },
            sso: SessionLengthRule {
                length_ms: Some(120 * 60_000),
                idle_timeout_ms: None,
            },
        })
    );
    adapter.forget_session_lengths();
    assert_eq!(source.forgotten.load(Ordering::SeqCst), 1);

    // Out-of-range values sanitize away to None.
    let unset = AuthSessionLengthsAdapter(Arc::new(StubAuthLengths {
        answer: Ok(Some(AuthSessionLengths {
            standard: AuthSessionLengthRule {
                length_in_minutes: Some(1),
                idle_timeout_in_minutes: None,
            },
            sso: AuthSessionLengthRule::default(),
        })),
        forgotten: AtomicUsize::new(0),
    }));
    assert_eq!(unset.session_lengths().await?, None);

    // Errors propagate as AuthProviderError.
    let failing = AuthSessionLengthsAdapter(Arc::new(StubAuthLengths {
        answer: Err("db down".into()),
        forgotten: AtomicUsize::new(0),
    }));
    assert!(failing.session_lengths().await.is_err());
    Ok(())
}

#[tokio::test]
async fn analytics_realtime_access_and_exception_item_creates_deliver_over_valkey() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let Some((ch_db, _ch_client)) =
        ou_db_ch::testing::fresh_clickhouse_tables(&["ExceptionItemV3"]).await?
    else {
        return Ok(());
    };
    let ch_extra = [("CLICKHOUSE_DATABASE", ch_db.database())];
    let composition = composition(&services, &ch_extra).await?;
    let pool = &composition.datastores.postgres;

    // 1. Seed a real project, two services, and a label attached only to service_a.
    let project_id = Uuid::new_v4();
    let label_a = Uuid::new_v4();
    let service_a = Uuid::new_v4();
    let service_b = Uuid::new_v4();
    let slug = format!("rt-analytics-{}", project_id.simple());
    sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'RT Analytics', $2)"#)
        .bind(project_id)
        .bind(&slug)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ($1, 1, $2, 'Label A', $3, '#000000')"#,
    )
    .bind(label_a)
    .bind(project_id)
    .bind(format!("lbl-a-{}", label_a.simple()))
    .execute(pool)
    .await?;
    for (svc_id, name) in [(service_a, "Service A"), (service_b, "Service B")] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "retainTelemetryDataForDays") VALUES ($1, 1, $2, $3, $4, 15)"#,
        )
        .bind(svc_id)
        .bind(project_id)
        .bind(name)
        .bind(format!("svc-{}", svc_id.simple()))
        .execute(pool)
        .await?;
    }
    sqlx::query(r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ($1, $2)"#)
        .bind(service_a)
        .bind(label_a)
        .execute(pool)
        .await?;

    // Verify AnalyticsRealtimeAccessAdapter computes exact service scopes from PG.
    let adapter = AnalyticsRealtimeAccessAdapter::on_postgres(pool.clone());
    let pid_str = project_id.to_string();
    let svc_a_str = service_a.to_string();
    let svc_b_str = service_b.to_string();

    let mut label_props = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(&pid_str));
    label_props.user_tenant_access_permission.insert(
        pid_str.clone(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ReadTelemetryException").with_labels([label_a.to_string()])
            ],
            is_sso_sign_in_awaited: false,
        },
    );
    let label_scope = adapter.read_scope(&label_props, "ExceptionItemV3").await?;
    assert!(!label_scope.is_project_wide());
    assert!(label_scope.is_readable(&svc_a_str));
    assert!(!label_scope.is_readable(&svc_b_str));
    assert!(!label_scope.is_readable(""));

    let mut wide_props = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(&pid_str));
    wide_props.user_tenant_access_permission.insert(
        pid_str.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectMember")],
            is_sso_sign_in_awaited: false,
        },
    );
    let wide_scope = adapter.read_scope(&wide_props, "ExceptionItemV3").await?;
    assert!(wide_scope.is_project_wide());
    assert!(wide_scope.is_readable(&svc_a_str));
    assert!(wide_scope.is_readable(&svc_b_str));
    assert!(wide_scope.is_readable(""));

    // 2. Verify ClickHouseInserts::with_realtime emits ExceptionItemV3 creates over real Valkey pub/sub.
    let bus = composition
        .database
        .realtime_bus()
        .ok_or("composition has a realtime bus")?;
    let mut rx = bus.peer().subscribe_cluster().await?;
    let inserts = ClickHouseInserts::new(composition.datastores.clickhouse.clone())
        .with_realtime(composition.database.realtime_model_emitter());
    let exc_id = Uuid::now_v7().to_string();
    let now_str = chrono::Utc::now()
        .format("%Y-%m-%d %H:%M:%S%.3f")
        .to_string();
    let retention_str = (chrono::Utc::now() + chrono::Duration::days(15))
        .format("%Y-%m-%d %H:%M:%S%.3f")
        .to_string();
    let row = json!({
        "_id": exc_id,
        "createdAt": now_str,
        "time": now_str,
        "timeUnixNano": chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0),
        "projectId": pid_str,
        "serviceId": svc_a_str,
        "message": "NullReferenceException",
        "exceptionType": "TypeError",
        "fingerprint": format!("fp-{}", Uuid::new_v4().simple()),
        "retentionDate": retention_str,
    });
    inserts
        .append(&WalRecord {
            table: "ExceptionItemV3".to_string(),
            payload: format!("{row}\n").into_bytes(),
        })
        .await?;

    let mut found = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while let Ok(Some(msg)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if let ClusterMessage::ModelEvents {
            tenant_id,
            model_name,
            event_type,
            model_ids,
            owner_ids,
            ..
        } = msg
        {
            if model_name == "ExceptionItemV3" && tenant_id.eq_ignore_ascii_case(&pid_str) {
                found = Some((event_type, model_ids, owner_ids));
                break;
            }
        }
    }
    let (event_type, model_ids, owner_ids) =
        found.ok_or("expected ExceptionItemV3 realtime event over Valkey")?;
    assert_eq!(event_type, ModelEventType::Create);
    assert_eq!(model_ids, vec![exc_id.clone()]);
    assert_eq!(
        owner_ids
            .get(&exc_id.to_ascii_lowercase())
            .map(String::as_str),
        Some(svc_a_str.to_ascii_lowercase().as_str())
    );

    // 3. Also verify POST /api/exceptions emits via AnalyticsApiState's realtime emitter.
    let files = crate::support::image()?;
    let env = services.env(&ch_extra);
    let server = crate::support::compose(&env, files.path(), Vec::new()).await?;
    crate::support::mounted(&server).await?;
    let cookie = master_admin_cookie(pool, &env).await?;
    let api_exc_id = Uuid::now_v7().to_string();
    let body = json!({
        "data": {
            "_id": api_exc_id,
            "serviceId": svc_b_str,
            "primaryEntityId": svc_b_str,
            "time": now_str,
            "timeUnixNano": chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0),
            "message": "Created via API",
            "exceptionType": "RuntimeError",
            "fingerprint": format!("fp-api-{}", Uuid::new_v4().simple()),
        }
    });
    let ans = post_json(
        &server.router,
        "/api/exceptions",
        &body,
        &[("cookie", cookie.as_str()), ("tenantid", pid_str.as_str())],
    )
    .await?;
    assert_eq!(ans.status, StatusCode::OK, "body: {}", ans.body);
    let mut found_api = None;
    let deadline2 = tokio::time::Instant::now() + Duration::from_secs(3);
    while let Ok(Some(msg)) = tokio::time::timeout_at(deadline2, rx.recv()).await {
        if let ClusterMessage::ModelEvents {
            tenant_id,
            model_name,
            event_type,
            model_ids,
            owner_ids,
            ..
        } = msg
        {
            if model_name == "ExceptionItemV3"
                && tenant_id.eq_ignore_ascii_case(&pid_str)
                && model_ids
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case(&api_exc_id))
            {
                found_api = Some((event_type, model_ids, owner_ids));
                break;
            }
        }
    }
    let (api_event_type, api_ids, api_owners) =
        found_api.ok_or("expected API-created ExceptionItemV3 realtime event over Valkey")?;
    assert_eq!(api_event_type, ModelEventType::Create);
    assert!(api_ids
        .iter()
        .any(|id| id.eq_ignore_ascii_case(&api_exc_id)));
    assert_eq!(
        api_owners
            .get(&api_exc_id.to_ascii_lowercase())
            .map(String::as_str),
        Some(svc_b_str.to_ascii_lowercase().as_str())
    );
    Ok(())
}

/// The socket's routes of `composition`'s server, on its own bus.
async fn socket_of(composition: &Composition, key: &TokenSigningKey) -> TestResult<Router> {
    let auth = Arc::new(PgAuthResolver::with_signing_key(
        composition.datastores.postgres.clone(),
        PgAuthSettings::default(),
        key.active_key().to_string(),
    ));
    let bus = composition
        .database
        .realtime_bus()
        .ok_or("the server has no bus")?;
    Ok(realtime::router(composition, key, &auth, bus).await?)
}

/// A page that long-polls keeps its session whichever server its requests reach, one that
/// started after it too: the sessions are in Valkey, where a server that did not hear of one
/// finds it.
#[tokio::test]
async fn a_page_polls_through_a_server_that_started_after_it() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let first = composition(&services, &[]).await?;
    let Some(valkey) = first.datastores.cache.clone() else {
        return Ok(());
    };
    let key = signing_key();
    let opened = get(
        &socket_of(&first, &key).await?,
        "/realtime/socket/?EIO=4&transport=polling",
        &[],
    )
    .await?;
    assert_eq!(opened.status, StatusCode::OK, "{}", opened.body);
    let handshake: Value = serde_json::from_str(opened.body.strip_prefix('0').unwrap_or_default())?;
    let sid = handshake["sid"].as_str().ok_or("no session")?;
    assert!(valkey
        .get(&format!("oneuptime:realtime:polling-sid:{sid}"))
        .await?
        .is_some());

    let second = composition(&services, &[]).await?;
    let mut ping = request(
        Method::POST,
        &format!("/realtime/socket/?EIO=4&transport=polling&sid={sid}"),
        &[("content-type", "text/plain;charset=UTF-8")],
    )?;
    *ping.body_mut() = Body::from("2");
    let taken = send(&socket_of(&second, &key).await?, ping).await?;
    assert_eq!((taken.status, &*taken.body), (StatusCode::OK, "ok"));
    Ok(())
}

/// An incident whose postmortem Ada writes in the editor, on a composed server.
struct WrittenTogether {
    composition: Composition,
    store: PgPostmortemDocumentStore,
    project: String,
    incident: Uuid,
    ada: String,
    /// What another server hears of the live updates.
    heard: mpsc::Receiver<ClusterMessage>,
    _services: Services,
}

impl WrittenTogether {
    async fn start() -> TestResult<Option<Self>> {
        let Some(services) = Services::start().await? else {
            return Ok(None);
        };
        let composition = composition(&services, &[]).await?;
        let pool = &composition.datastores.postgres;
        // What waits to be told is kept in the jobs' table, which a server makes as it starts.
        workers::ensure_queue(pool).await?;
        let [project, state, severity, incident, ada] = [(); 5].map(|()| Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name") VALUES ($1, 1, $1::text || '@acme.test', $1::text, 'Ada')"#,
        )
        .bind(ada)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $1::text)"#,
        )
        .bind(project)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState") VALUES ($1, 1, $2, 'Investigating', $1::text, '#ef4444', 1, TRUE)"#,
        )
        .bind(state)
        .bind(project)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'Critical', $1::text, '#dc2626', 1)"#,
        )
        .bind(severity)
        .bind(project)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId") VALUES ($1, 1, $2, 'Checkout is down', $1::text, $3, $4)"#,
        )
        .bind(incident)
        .bind(project)
        .bind(state)
        .bind(severity)
        .execute(pool)
        .await?;
        let heard = composition
            .database
            .realtime_bus()
            .ok_or("composition has a realtime bus")?
            .peer()
            .subscribe_cluster()
            .await?;
        Ok(Some(Self {
            store: realtime::postmortem_store(&composition),
            project: project.to_string(),
            incident,
            ada: ada.to_string(),
            heard,
            composition,
            _services: services,
        }))
    }

    /// Ada opens the postmortem and writes `markdown` in it.
    async fn write(&self, markdown: &str) -> TestResult {
        let incident = self.incident.to_string();
        self.store
            .open_document(&self.project, &incident, &[])
            .await?;
        let state = self
            .store
            .read_document_state(self.incident)
            .await?
            .ok_or("the postmortem has no document")?;
        let document = create_ydoc_from_state(&state)?;
        apply_markdown_to_ydoc(&document, markdown);
        assert!(
            self.store
                .apply_update(
                    &self.project,
                    &incident,
                    &encode_ydoc_state(&document),
                    Some(&self.ada),
                )
                .await?
        );
        Ok(())
    }

    /// What the document reads now.
    async fn document(&self) -> TestResult<String> {
        let state = self
            .store
            .read_document_state(self.incident)
            .await?
            .ok_or("the postmortem has no document")?;
        Ok(ydoc_to_markdown(&create_ydoc_from_state(&state)?))
    }

    /// The first thing another server hears that `is_it` answers for. All servers on a Valkey hear
    /// each other, other tests' too: `is_it` answers for this project's alone.
    async fn hears<T>(&mut self, is_it: impl Fn(&ClusterMessage) -> Option<T>) -> TestResult<T> {
        let heard = tokio::time::timeout(LIMIT, async {
            while let Some(message) = self.heard.recv().await {
                if let Some(it) = is_it(&message) {
                    return Some(it);
                }
            }
            None
        })
        .await?;
        Ok(heard.ok_or("the live updates ended")?)
    }
}

/// A note saved from the postmortem's editor is a change of the incident as any other: its hooks
/// run, and the pages that show the incident are told.
#[tokio::test]
async fn a_note_saved_from_the_editor_is_a_change_of_its_incident() -> TestResult {
    let Some(mut world) = WrittenTogether::start().await? else {
        return Ok(());
    };
    world.write("The cache was full.").await?;
    let id = world.incident.to_string();
    let saved = world.store.write_back(&id).await?;
    assert!(saved.is_note_written);
    let project = world.project.clone();
    let told = world
        .hears(|message| match message {
            ClusterMessage::ModelEvents {
                tenant_id,
                model_name,
                event_type,
                model_ids,
                ..
            } if *tenant_id == project && model_name == "Incident" => {
                Some((*event_type, model_ids.clone()))
            }
            _ => None,
        })
        .await?;
    assert_eq!(told, (ModelEventType::Update, vec![id]));
    Ok(())
}

/// Once the people who write a postmortem together are done, the incident's channels hear what it
/// says and who wrote it.
#[tokio::test]
async fn an_incidents_channels_hear_of_its_postmortem_once_its_writers_are_done() -> TestResult {
    let Some(world) = WrittenTogether::start().await? else {
        return Ok(());
    };
    let pool = &world.composition.datastores.postgres;
    // The channels have not been told of the incident itself yet: what else they are to hear waits
    // on this job, where it can be read.
    let record = WorkspaceRecord::new(
        world.project.clone(),
        WorkspaceEventType::Incident,
        world.incident.to_string(),
    );
    let key = record_created_follow_up_key(&record).ok_or("an incident has a follow-up")?;
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key") VALUES ($1, '{}', 'running', $2)"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(&key)
    .execute(pool)
    .await?;

    world.write("The cache was full.").await?;
    let settled = world
        .store
        .settle(
            &world.incident.to_string(),
            chrono::Utc::now() + chrono::Duration::minutes(1),
        )
        .await?;
    let entry = settled.feed_id.ok_or("the incident's feed has no entry")?;
    let said: String = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "_id" = $1::uuid"#,
    )
    .bind(&entry)
    .fetch_one(pool)
    .await?;
    let waiting: Value = sqlx::query_scalar(
        r#"SELECT COALESCE("payload"->'held', '[]'::jsonb) FROM "ou_jobs" WHERE "idempotency_key" = $1"#,
    )
    .bind(&key)
    .fetch_one(pool)
    .await?;
    let is_told = waiting.as_array().is_some_and(|messages| {
        messages.iter().any(|message| {
            message["markdown"] == json!(said) && message["authorUserId"] == json!(world.ada)
        })
    });
    assert!(is_told, "{said}: {waiting}");
    Ok(())
}

/// A note written elsewhere - by a workflow, through the API - goes into the document people have
/// open: the server that serves them is told, and saving what they write does not undo it.
#[tokio::test]
async fn a_note_written_elsewhere_goes_into_the_document_its_writers_have_open() -> TestResult {
    let Some(mut world) = WrittenTogether::start().await? else {
        return Ok(());
    };
    world.write("The cache was full.").await?;
    let id = world.incident.to_string();
    world.store.write_back(&id).await?;

    let mut note = serde_json::Map::new();
    note.insert(
        "postmortemNote".to_string(),
        json!("The cache was full, and nobody was paged."),
    );
    let mut props = InteractionProps::root();
    props.tenant_id = Some(world.project.clone());
    world
        .composition
        .database
        .service()
        .update_one_by_id(
            find_table("Incident").ok_or("Incident is a table")?,
            world.incident,
            note,
            None,
            &props,
        )
        .await?;

    let project = world.project.clone();
    let told = world
        .hears(|message| match message {
            ClusterMessage::PostmortemEvent {
                tenant_id,
                incident_id,
                ..
            } if *tenant_id == project => Some(incident_id.clone()),
            _ => None,
        })
        .await?;
    assert_eq!(told, id);
    assert_eq!(
        world.document().await?.trim(),
        "The cache was full, and nobody was paged."
    );
    // Their next save has nothing of it to undo.
    assert!(!world.store.write_back(&id).await?.is_note_written);
    Ok(())
}

/// A page of the Dashboard that long-polls the live updates of a composed server.
struct OpenPage<'a> {
    router: &'a Router,
    cookie: &'a str,
    socket: String,
}

impl<'a> OpenPage<'a> {
    async fn open(router: &'a Router, cookie: &'a str) -> TestResult<Self> {
        let socket = "/realtime/socket/?EIO=4&transport=polling".to_string();
        let opened = get(router, &socket, &[("cookie", cookie)]).await?;
        let handshake: Value =
            serde_json::from_str(opened.body.strip_prefix('0').unwrap_or_default())?;
        let sid = handshake["sid"].as_str().ok_or("no session")?;
        let page = Self {
            router,
            cookie,
            socket: format!("{socket}&sid={sid}"),
        };
        page.says("40").await?;
        Ok(page)
    }

    async fn says(&self, packet: &str) -> TestResult {
        let mut said = request(Method::POST, &self.socket, &[("cookie", self.cookie)])?;
        *said.body_mut() = Body::from(packet.to_string());
        let taken = send(self.router, said).await?;
        assert_eq!((taken.status, &*taken.body), (StatusCode::OK, "ok"));
        Ok(())
    }

    /// Every packet it gets, up to `last`.
    async fn hears(&self, last: &str) -> TestResult<Vec<String>> {
        let hearing = async {
            let mut heard: Vec<String> = Vec::new();
            while !heard.iter().any(|packet| packet == last) {
                let polled = get(self.router, &self.socket, &[("cookie", self.cookie)]).await?;
                assert_eq!(polled.status, StatusCode::OK, "{}", polled.body);
                for packet in polled.body.split('\u{1e}') {
                    match packet {
                        "2" => self.says("3").await?,
                        packet => heard.push(packet.to_string()),
                    }
                }
            }
            TestResult::Ok(heard)
        };
        tokio::time::timeout(LIMIT, hearing)
            .await
            .map_err(|_| format!("the page did not hear {last}"))?
    }
}

/// Which products a project has set up is read once by the page: the first record of a product
/// made through the API tells it to read that again, and so does the last one's delete (#17123).
#[test]
fn a_product_set_up_through_the_api_and_emptied_again_reaches_the_open_page() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let files = image()?;
        let env = services.env(&[
            ("HOST", "oneuptime.example.com"),
            ("ONEUPTIME_SECRET", concat!("usage-test-", "cluster-key")),
            ("ENCRYPTION_SECRET", concat!("usage-test-", "secret")),
        ]);
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let router = &server.router;
        let admin = master_admin_cookie(&pool, &env).await?;
        let page = OpenPage::open(router, &admin).await?;

        let [acme, globex] = [(); 2].map(|()| Uuid::new_v4().to_string());
        for project in [&acme, &globex] {
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
                   VALUES ($1::uuid, 1, 'Project', $1)"#,
            )
            .bind(project)
            .execute(&pool)
            .await?;
            let listen = json!(["ListenToProjectUsage", {"tenantId": project}]);
            page.says(&format!("420{listen}")).await?;
            page.hears(r#"430[{"outcome":"Joined"}]"#).await?;
        }
        let usage_of = |project: &str| format!(r#"42["{project}-ProjectUsage",{{}}]"#);
        let add_fleet = async |project: &str, name: &str| -> TestResult<String> {
            let made = post_json(
                router,
                "/api/iot-fleet",
                &json!({"data": {"projectId": project, "name": name}}),
                &[("cookie", &admin), ("tenantid", project)],
            )
            .await?;
            assert_eq!(made.status, StatusCode::OK, "{}", made.body);
            Ok(made.json()?["_id"].as_str().ok_or("no id")?.to_string())
        };
        let delete_fleet = async |project: &str, fleet: &str| -> TestResult {
            let gone = send(
                router,
                request(
                    Method::DELETE,
                    &format!("/api/iot-fleet/{fleet}"),
                    &[("cookie", &admin), ("tenantid", project)],
                )?,
            )
            .await?;
            assert_eq!(gone.status, StatusCode::OK, "{}", gone.body);
            Ok(())
        };

        // Acme's first fleet.
        let first = add_fleet(&acme, "Sensors").await?;
        assert_eq!(page.hears(&usage_of(&acme)).await?, [usage_of(&acme)]);
        // Its second, and one of the two deleted, change nothing: the next thing the page hears
        // is Globex's first.
        let second = add_fleet(&acme, "Cameras").await?;
        delete_fleet(&acme, &first).await?;
        add_fleet(&globex, "Meters").await?;
        assert_eq!(page.hears(&usage_of(&globex)).await?, [usage_of(&globex)]);
        // Acme's last one gone.
        delete_fleet(&acme, &second).await?;
        assert_eq!(page.hears(&usage_of(&acme)).await?, [usage_of(&acme)]);
        Ok(())
    })
}
