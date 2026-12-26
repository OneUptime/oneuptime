//! The hooks this crate registers, run by `PgService` over a real PostgreSQL holding the
//! Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`), as Node's services run them.

use axum::extract::State as AxumState;
use axum::routing::post;
use axum::{Json, Router};
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps, ModelHooks,
    PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_notifications::model_hooks::{
    only_links_made_by_sign_in, register_model_hooks, VideoCallConnectionOAuthRevocationHooks,
    WorkspaceUserAuthTokenHooks, VIDEO_CALL_CONNECTION_TABLE, WORKSPACE_USER_AUTH_TOKEN_TABLE,
    WRITTEN_BY_SIGN_IN_ONLY_MESSAGE,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use ou_testkit::CapturedLog;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const USER: &str = "22222222-2222-4222-8222-222222222222";
const SIGNED_IN_LINK: &str = "33333333-3333-4333-8333-333333333333";
const TYPED_IN_LINK: &str = "44444444-4444-4444-8444-444444444444";
const OTHER_PROJECT: &str = "55555555-5555-4555-8555-555555555555";
const MATTERMOST_LINK: &str = "66666666-6666-4666-8666-666666666666";
const OTHER_CHAT_LINK: &str = "77777777-7777-4777-8777-777777777777";

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn table() -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(WORKSPACE_USER_AUTH_TOKEN_TABLE).ok_or_else(|| "no table".to_string())
}

/// A person signed in to the project, who is not OneUptime.
fn member() -> InteractionProps {
    InteractionProps {
        user_id: Some(USER.to_string()),
        tenant_id: Some(PROJECT.to_string()),
        ..InteractionProps::default()
    }
}

/// How many rows of `table` are not deleted.
async fn count(pool: &PgPool, table: &str) -> Result<i64, sqlx::Error> {
    let sql = format!("SELECT count(*) FROM \"{table}\" WHERE \"deletedAt\" IS NULL");
    let (count,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .fetch_one(pool)
        .await?;
    Ok(count)
}

/// The ids of `rows`, sorted.
fn ids(rows: &[PgRow]) -> Vec<String> {
    let mut ids: Vec<String> = rows
        .iter()
        .filter_map(|row| row.get("_id").and_then(Value::as_str).map(str::to_string))
        .collect();
    ids.sort();
    ids
}

#[test]
fn a_read_names_only_the_links_a_sign_in_wrote_unless_it_asks_about_the_creator() {
    assert_eq!(
        only_links_made_by_sign_in(object(json!({ "userId": USER }))),
        object(json!({ "userId": USER, "createdByUserId": { "_type": "IsNull" } }))
    );
    assert_eq!(
        only_links_made_by_sign_in(Map::new()),
        object(json!({ "createdByUserId": { "_type": "IsNull" } }))
    );
    for asked in [
        json!({ "createdByUserId": USER }),
        json!({ "createdByUserId": { "_type": "NotNull" } }),
        json!({ "createdByUser": { "_id": USER } }),
    ] {
        assert_eq!(
            only_links_made_by_sign_in(object(asked.clone())),
            object(asked)
        );
    }
}

#[test]
fn the_hooks_register_once() -> Result<(), HookRegistryError> {
    let mut registry = PgHookRegistry::new();
    register_model_hooks(&mut registry)?;
    assert_eq!(
        registry.table_names(),
        vec![
            "AlertVideoCall",
            "IncidentVideoCall",
            "IncomingCallPolicy",
            "IncomingCallPolicyEscalationRule",
            "ProjectSMTPConfig",
            "UserIncomingCallNumber",
            VIDEO_CALL_CONNECTION_TABLE,
            "WorkspaceNotificationSummary",
            WORKSPACE_USER_AUTH_TOKEN_TABLE,
            "WorkspaceUserGroup",
        ]
    );
    assert_eq!(
        register_model_hooks(&mut registry),
        Err(HookRegistryError::AlreadyRegistered(
            WORKSPACE_USER_AUTH_TOKEN_TABLE
        ))
    );
    Ok(())
}

#[tokio::test]
async fn links_are_read_and_written_as_nodes_service_reads_and_writes_them() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let statements = [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"User\" (_id, version, email, name, slug) VALUES ('{USER}', 1, 'someone@example.com', 'Someone', 'someone')"),
        format!("INSERT INTO \"WorkspaceUserAuthToken\" (_id, version, \"projectId\", \"userId\", \"authToken\", \"workspaceUserId\", \"workspaceType\", \"miscData\") VALUES ('{SIGNED_IN_LINK}', 1, '{PROJECT}', '{USER}', '', 'U1', 'Slack', '{{}}')"),
        format!("INSERT INTO \"WorkspaceUserAuthToken\" (_id, version, \"projectId\", \"userId\", \"authToken\", \"workspaceUserId\", \"workspaceType\", \"miscData\", \"createdByUserId\") VALUES ('{TYPED_IN_LINK}', 1, '{PROJECT}', '{USER}', '', 'U2', 'Slack', '{{}}', '{USER}')"),
    ];
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(&pool)
            .await?;
    }
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let table = table()?;
    let root = InteractionProps::root();

    // A read finds the link a sign-in wrote, and not the one typed in through the API...
    let found = service
        .find_by(table, Map::new(), None, None, 0, 10, &root, false)
        .await?;
    assert_eq!(ids(&found.rows), vec![SIGNED_IN_LINK.to_string()]);
    let found = service
        .find_by(
            table,
            object(json!({ "_id": TYPED_IN_LINK })),
            None,
            None,
            0,
            10,
            &root,
            false,
        )
        .await?;
    assert!(found.rows.is_empty());
    // ...unless it asks about the creator, as the cleanup's reads do.
    let found = service
        .find_by(
            table,
            object(json!({ "createdByUserId": USER })),
            None,
            None,
            0,
            10,
            &root,
            false,
        )
        .await?;
    assert_eq!(ids(&found.rows), vec![TYPED_IN_LINK.to_string()]);

    // OneUptime writes links; anybody else is refused, whatever they may otherwise write.
    let data = object(json!({
        "projectId": PROJECT,
        "userId": USER,
        "authToken": "",
        "workspaceUserId": "U3",
        "workspaceType": "MicrosoftTeams",
        "miscData": {},
    }));
    service.create(table, data.clone(), &root, vec![]).await?;
    let hooks = WorkspaceUserAuthTokenHooks;
    let refused = hooks
        .on_before_create(
            HookContext {
                service: &service,
                table,
            },
            CreateBy::new(data, member()),
        )
        .await;
    assert!(matches!(
        refused,
        Err(DbError::NotAuthorized(message)) if message == WRITTEN_BY_SIGN_IN_ONLY_MESSAGE
    ));

    let rename = || {
        UpdateBy::new(
            object(json!({ "_id": SIGNED_IN_LINK })),
            object(json!({ "workspaceUserId": "U4" })),
            root.clone(),
        )
    };
    assert_eq!(service.update_by(table, rename()).await?, 1);
    let mut by_member = rename();
    by_member.props = member();
    let refused = hooks
        .on_before_update(
            HookContext {
                service: &service,
                table,
            },
            by_member,
        )
        .await;
    assert!(matches!(
        refused,
        Err(DbError::NotAuthorized(message)) if message == WRITTEN_BY_SIGN_IN_ONLY_MESSAGE
    ));
    Ok(())
}

#[tokio::test]
async fn a_link_that_goes_takes_its_chats_notification_methods_in_its_project() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let statements = [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme'), ('{OTHER_PROJECT}', 1, 'Other', 'other')"),
        format!("INSERT INTO \"User\" (_id, version, email, name, slug) VALUES ('{USER}', 1, 'someone@example.com', 'Someone', 'someone')"),
        format!("INSERT INTO \"WorkspaceUserAuthToken\" (_id, version, \"projectId\", \"userId\", \"authToken\", \"workspaceUserId\", \"workspaceType\", \"miscData\") VALUES ('{SIGNED_IN_LINK}', 1, '{PROJECT}', '{USER}', '', 'U1', 'Slack', '{{}}'), ('{TYPED_IN_LINK}', 1, '{PROJECT}', NULL, '', 'U2', 'MicrosoftTeams', '{{}}'), ('{MATTERMOST_LINK}', 1, '{PROJECT}', '{USER}', '', 'M1', 'Mattermost', '{{}}'), ('{OTHER_CHAT_LINK}', 1, '{PROJECT}', '{USER}', '', 'O1', 'Other', '{{}}')"),
        format!("INSERT INTO \"UserSlack\" (_id, version, \"projectId\", \"userId\", \"slackUserId\") VALUES (gen_random_uuid(), 1, '{PROJECT}', '{USER}', 'U1'), (gen_random_uuid(), 1, '{OTHER_PROJECT}', '{USER}', 'U1')"),
        format!("INSERT INTO \"UserMicrosoftTeams\" (_id, version, \"projectId\", \"userId\", \"microsoftTeamsUserId\") VALUES (gen_random_uuid(), 1, '{PROJECT}', '{USER}', 'T1')"),
        format!("INSERT INTO \"UserMattermost\" (_id, version, \"projectId\", \"userId\", \"mattermostUserId\") VALUES (gen_random_uuid(), 1, '{PROJECT}', '{USER}', 'M1')"),
    ];
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(&pool)
            .await?;
    }
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let table = table()?;

    // The Slack link goes, and the person's Slack method in its project with it; their
    // Slack method in another project, and their methods of the other chats, stay.
    let deleted = service
        .delete_by(
            table,
            DeleteBy::new(
                object(json!({ "_id": SIGNED_IN_LINK })),
                InteractionProps::root(),
            ),
        )
        .await?;
    assert_eq!(deleted, 1);
    assert_eq!(count(&pool, "UserSlack").await?, 1);
    assert_eq!(count(&pool, "UserMicrosoftTeams").await?, 1);
    assert_eq!(count(&pool, "UserMattermost").await?, 1);

    // A Mattermost link takes the Mattermost method; a link of nobody, or of a chat with no
    // methods, takes nothing with it.
    service
        .delete_by(
            table,
            DeleteBy::new(
                object(json!({ "createdByUserId": { "_type": "IsNull" } })),
                InteractionProps::root(),
            ),
        )
        .await?;
    assert_eq!(count(&pool, "WorkspaceUserAuthToken").await?, 0);
    assert_eq!(count(&pool, "UserSlack").await?, 1);
    assert_eq!(count(&pool, "UserMicrosoftTeams").await?, 1);
    assert_eq!(count(&pool, "UserMattermost").await?, 0);
    Ok(())
}

#[tokio::test]
async fn deleting_video_call_connection_revokes_oauth_when_last_connection_goes() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    type RevokeCallLog = Arc<Mutex<Vec<(String, String)>>>;

    let captured: RevokeCallLog = Arc::new(Mutex::new(Vec::new()));
    let cap_zoom = Arc::clone(&captured);
    let cap_zoom_refresh = Arc::clone(&captured);
    let cap_google = Arc::clone(&captured);
    let app = Router::new()
        .route(
            "/zoom/token",
            post(
                |AxumState(log): AxumState<RevokeCallLog>, body: String| async move {
                    log.lock().push(("zoom_refresh".to_string(), body));
                    Json(json!({
                        "access_token": "fresh-zoom-access",
                        "refresh_token": "fresh-zoom-refresh",
                        "expires_in": 3600
                    }))
                },
            )
            .with_state(cap_zoom_refresh),
        )
        .route(
            "/zoom/revoke",
            post(
                |AxumState(log): AxumState<RevokeCallLog>, body: String| async move {
                    log.lock().push(("zoom_revoke".to_string(), body));
                    Json(json!({ "status": "success" }))
                },
            )
            .with_state(cap_zoom),
        )
        .route(
            "/google/revoke",
            post(
                |AxumState(log): AxumState<RevokeCallLog>, body: String| async move {
                    log.lock().push(("google_revoke".to_string(), body));
                    Json(json!({}))
                },
            )
            .with_state(cap_google),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");

    let zoom_conn_1 = "88888888-8888-4888-8888-888888888801";
    let zoom_conn_2 = "88888888-8888-4888-8888-888888888802";
    let google_conn = "88888888-8888-4888-8888-888888888803";
    let zoom_secrets = json!({
        "accessToken": "expired-access",
        "accessTokenExpiresAt": "2020-01-01T00:00:00Z",
        "refreshToken": "zoom-rt-1"
    })
    .to_string();
    let google_secrets = json!({
        "accessToken": "google-at-1",
        "refreshToken": "google-rt-1"
    })
    .to_string();

    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1::uuid, 1, 'Acme', 'acme')"#,
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    for (id, name, provider, acct, sec) in [
        (
            zoom_conn_1,
            "Zoom 1",
            "Zoom",
            "zoom-acct-1",
            zoom_secrets.as_str(),
        ),
        (
            zoom_conn_2,
            "Zoom 2",
            "Zoom",
            "zoom-acct-1",
            zoom_secrets.as_str(),
        ),
        (
            google_conn,
            "Meet 1",
            "GoogleMeet",
            "google-acct-1",
            google_secrets.as_str(),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "VideoCallConnection" (
                   _id, version, "projectId", name, provider, "authMethod",
                   "connectedAccount", "connectedAccountId", config, secrets
               ) VALUES ($1::uuid, 1, $2::uuid, $3, $4, 'OAuth', $5, $5, '{}'::jsonb, $6)"#,
        )
        .bind(id)
        .bind(PROJECT)
        .bind(name)
        .bind(provider)
        .bind(acct)
        .bind(sec)
        .execute(&pool)
        .await?;
    }

    let mut hooks = PgHookRegistry::new();
    let withdraws = Arc::new(VideoCallConnectionOAuthRevocationHooks::with_endpoints(
        Some("zoom-cid".to_string()),
        Some("zoom-csec".to_string()),
        format!("{base}/zoom/token"),
        format!("{base}/zoom/revoke"),
        format!("{base}/google/revoke"),
    ));
    hooks.register_additional(
        VIDEO_CALL_CONNECTION_TABLE,
        Arc::clone(&withdraws) as Arc<dyn ModelHooks>,
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let vc_table = find_pg_table(VIDEO_CALL_CONNECTION_TABLE)
        .ok_or_else(|| "no VideoCallConnection".to_string())?;

    // Deleting first Zoom connection while second shares the same account must NOT revoke yet.
    service
        .delete_by(
            vc_table,
            DeleteBy::new(
                object(json!({ "_id": zoom_conn_1 })),
                InteractionProps::root(),
            ),
        )
        .await?;
    assert!(captured.lock().is_empty());

    // Deleting the last Zoom connection refreshes the expired access token and revokes it.
    service
        .delete_by(
            vc_table,
            DeleteBy::new(
                object(json!({ "_id": zoom_conn_2 })),
                InteractionProps::root(),
            ),
        )
        .await?;
    {
        let log = captured.lock();
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].0, "zoom_refresh");
        assert!(log[0].1.contains("refresh_token=zoom-rt-1"));
        assert_eq!(log[1].0, "zoom_revoke");
        assert!(log[1].1.contains("token=fresh-zoom-access"));
    }

    // Deleting the Google Meet connection revokes its refresh token.
    let hook = || HookContext {
        service: &service,
        table: vc_table,
    };
    let google = || {
        DeleteBy::new(
            object(json!({ "_id": google_conn })),
            InteractionProps::root(),
        )
    };
    let mut unread = withdraws.on_before_delete(hook(), google()).await?;
    service.delete_by(vc_table, google()).await?;
    {
        let log = captured.lock();
        assert_eq!(log.len(), 3);
        assert_eq!(log[2].0, "google_revoke");
        assert!(log[2].1.contains("token=google-rt-1"));
    }

    // Another connection may use an account when the database does not say whether one does.
    pool.close().await;
    let log = CapturedLog::default();
    {
        let _listening = log.listen();
        withdraws
            .on_delete_success(hook(), &mut unread, &[])
            .await?;
    }
    assert_eq!(captured.lock().len(), 3);
    let lines = log.lines();
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("WARN The sign-in of a deleted video call connection")),
        "{lines:?}"
    );

    server.abort();
    Ok(())
}
