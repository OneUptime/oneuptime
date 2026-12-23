//! The live updates' socket: served only when it hears the other servers.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use ou_app::probes::ClickHouseInserts;
use ou_app::realtime::{self, AnalyticsRealtimeAccessAdapter, AuthSessionLengthsAdapter};
use ou_auth::session_length::{
    SessionLengthRule as AuthSessionLengthRule, SessionLengthSource as AuthSessionLengthSource,
    SessionLengths as AuthSessionLengths,
};
use ou_auth::AuthError;
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_db_ch::{IngestBuffer, WalRecord};
use ou_db_pg::{InteractionProps, UserPermission, UserTenantAccessPermission};
use ou_realtime::{
    AnalyticsRealtimeAccess, ClusterMessage, ModelEventType, RealtimeBus, SessionLengthRule,
    SessionLengths, SessionLengthsSource,
};
use serde_json::json;
use uuid::Uuid;

use crate::support::{
    composition, get, master_admin_cookie, post_json, request, send, signing_key, Deaf, Services,
    TestResult,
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

#[tokio::test]
async fn cross_replica_http_long_polling_survives_new_replica_via_valkey_session_cache(
) -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let comp_a = composition(&services, &[]).await?;
    if comp_a.datastores.cache.is_none() {
        return Ok(());
    }
    let key = signing_key();
    let auth_a = Arc::new(PgAuthResolver::with_signing_key(
        comp_a.datastores.postgres.clone(),
        PgAuthSettings::default(),
        key.active_key().to_string(),
    ));
    let bus_a = comp_a
        .database
        .realtime_bus()
        .ok_or("expected realtime bus on replica A")?;
    let router_a = realtime::router(&comp_a, &key, &auth_a, bus_a).await?;

    // 1. Open an Engine.IO v4 HTTP long-polling session on Replica A and extract its `sid`.
    let open = get(&router_a, "/realtime/socket/?EIO=4&transport=polling", &[]).await?;
    assert_eq!(open.status, StatusCode::OK, "handshake: {}", open.body);
    let json_payload = open
        .body
        .strip_prefix('0')
        .ok_or("expected Engine.IO open packet prefix '0'")?;
    let parsed: serde_json::Value = serde_json::from_str(json_payload)?;
    let sid = parsed["sid"]
        .as_str()
        .ok_or("expected sid in Engine.IO handshake")?
        .to_string();

    // 2. Boot Replica B AFTER Replica A opened `sid` (so Replica B missed Replica A's
    //    `PollingSessionOpened` pub/sub announcement and MUST find `sid` via Valkey
    //    `session_cache` attached in `ou-app/src/realtime.rs`, A5-T3-15).
    let comp_b = composition(&services, &[]).await?;
    let auth_b = Arc::new(PgAuthResolver::with_signing_key(
        comp_b.datastores.postgres.clone(),
        PgAuthSettings::default(),
        key.active_key().to_string(),
    ));
    let bus_b = comp_b
        .database
        .realtime_bus()
        .ok_or("expected realtime bus on replica B")?;
    let router_b = realtime::router(&comp_b, &key, &auth_b, bus_b).await?;

    // 3. Send an Engine.IO polling POST for Replica A's `sid` to Replica B: Replica B must
    //    recognize the active session via Valkey session_cache, relay it to Replica A, and
    //    answer 200 OK ("ok") rather than 400 "Session ID unknown".
    let poll_path = format!("/realtime/socket/?EIO=4&transport=polling&sid={sid}");
    let mut req = request(
        axum::http::Method::POST,
        &poll_path,
        &[("content-type", "text/plain;charset=UTF-8")],
    )?;
    *req.body_mut() = axum::body::Body::from("2");
    let relayed = send(&router_b, req).await?;
    assert_eq!(
        relayed.status,
        StatusCode::OK,
        "Replica B rejected valid session on Replica A (session_cache missing?): {}",
        relayed.body
    );
    Ok(())
}
