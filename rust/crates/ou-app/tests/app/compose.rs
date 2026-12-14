//! The composed server role: its datastores, its boot, and the routers of its
//! feature sets, at Node's paths, behind Node's middleware.

use std::net::SocketAddr;
use std::time::Duration;

use axum::extract::ConnectInfo;
use axum::http::Method;
use ou_app::features::{runtime_info, Routes};
use ou_app::frontend::page::{Slot, FORM_DOMAIN_PAGE_FILE};
use ou_app::keys::token_signing_key;
use ou_app::{AppError, AppFiles, BootPolicy, BootStep, ServerInputs};
use ou_auth::crypto_tokens::{JsonWebToken, UserSessionClaims};
use ou_auth::message_limits::MessageKind;
use ou_auth::store::{IdentityStore, UserRecord};
use ou_config::EnvSource;
use ou_domain_platform::security_data::DATA_PRODUCT_BADGE_NOT_SERVED;
use ou_frontend_host::spa::NOT_A_MASTER_ADMIN_MESSAGE;
use ou_frontend_host::testing::rows;
use ou_http_kit::cluster_key::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use ou_ingest::probe_ingest::MISSING_PROBE_ID_OR_KEY_MESSAGE;
use ou_runtime::RuntimeState;
use ou_wire::HEADER_MULTI_TENANT;
use serde_json::{json, Value};

use crate::support::{
    compose, config, get, identity_store, image, mounted, post_json, request, send, write,
    Services, TestResult, LIMIT, PLACEHOLDER,
};

const CLUSTER: &str = concat!("compose-test-", "cluster-key");

#[test]
fn the_image_s_files_are_where_node_keeps_them() {
    let default = AppFiles::from_env(&EnvSource::new());
    assert_eq!(
        default.root,
        std::path::PathBuf::from(AppFiles::DEFAULT_ROOT)
    );
    let custom = AppFiles::from_env(&EnvSource::from_pairs([(
        "ONEUPTIME_FILES_ROOT",
        "/srv/files",
    )]));
    assert_eq!(custom.app(), std::path::PathBuf::from("/srv/files/app"));
    assert_eq!(
        custom.common(),
        std::path::PathBuf::from("/srv/files/Common")
    );
}

fn names(list: &Value, key: &str) -> Vec<String> {
    list[key]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .map(|entry| entry["router"].as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn the_all_role_mounts_what_has_real_stores() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let files = image()?;
    write(
        files.path(),
        &format!("app/FeatureSet/Accounts/views/{FORM_DOMAIN_PAGE_FILE}"),
        format!(
            "<html><head><script>{PLACEHOLDER}</script><title>{}</title></head></html>",
            Slot::FormDomainPageTitle.marker()
        ),
    )?;
    let env = services.env(&[
        ("HOST", "oneuptime.example.com"),
        ("ONEUPTIME_SECRET", CLUSTER),
        ("APP_VERSION", "9.9.9"),
        ("PUBLIC_MESSAGE_RATE_LIMIT_PASSWORD_RESETS_PER_CONTACT", "1"),
        ("PUBLIC_MESSAGE_RATE_LIMIT_PASSWORD_RESETS_PER_IP", "100000"),
        // A switch Node warns of and falls back on: the platform warns of it
        // too, and serves as Node does.
        ("DISABLE_ON_CALL_CALENDAR_FEED", "maybe"),
    ]);
    let ran = BootStep::new("the database migrations", || async {
        Ok("nothing to do".to_string())
    });
    let server = compose(&env, files.path(), vec![ran]).await?;
    let mounts = mounted(&server).await?;
    assert!(mounts.mounted.len() >= 9);
    let router = &server.router;
    tokio::time::timeout(LIMIT, async {
        loop {
            if let Ok(ready) = get(router, "/status/ready", &[]).await {
                if ready.status == 200 {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;

    let info = get(router, "/api/runtime-info", &[]).await?.json()?;
    assert_eq!(info["role"], "all");
    assert_eq!(info["routesMounted"], true);
    let mounted_names = names(&info, "mounted");
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_admin::build_admin_router")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_notifications::router::notification_router")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_mcp::build_router")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_workflow::api::build_router")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_runbook::server_api::build_router")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_workers::WorkerRuntime")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_realtime::RealtimeServer")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_ingest::compatible::router")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_ingest::session_replay::router")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_ingest::monitor_ingest::router")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_telemetry::build_production_otlp_router")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_ingest::secondary::router")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_ingest::source_maps::router")));
    assert!(server.routes.otlp_service().is_some());
    let not_mounted_names = names(&info, "notMounted");
    for absent in [
        "markdown-files",
        "/metrics/probe-scheduling",
        "OneUptime Health's findings",
        "ou_notifications::router::notification_router",
        "ou_mcp::build_router",
        "ou_workflow::api::build_router",
        "ou_runbook::server_api::build_router",
        "ou_telemetry::otlp_http::build_otlp_http_router",
        "ou_ingest::secondary::router",
        "ou_ingest::source_maps::router",
    ] {
        assert!(
            !not_mounted_names.iter().any(|name| name.contains(absent)),
            "expected '{absent}' to be absent from notMounted: {not_mounted_names:?}"
        );
    }
    // The background jobs say which queues they work, and which of the
    // catalog's jobs they cannot run yet.
    assert!(
        info["queuesWorked"]
            .as_array()
            .is_some_and(|queues| !queues.is_empty()),
        "{info}"
    );
    assert!(info["unportedJobs"].is_array(), "{info}");
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_auth::router")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_base_api::BaseApiRouter")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_analytics_api::analytics_router")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_domain_incidents::build_router")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_ai::build_router")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_domain_platform")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_domain_core::build_router")));

    let own = [("host", "oneuptime.example.com")];
    let accounts = get(router, "/accounts/register", &own).await?;
    assert_eq!(accounts.status, 200);
    // The address a request came from is the frontends' too: a form
    // shown only to one address shows its name to that address alone.
    let guarded = "guarded.acme-six.test";
    let rows_error = |error: Box<dyn std::error::Error>| error.to_string();
    let project = rows::project(&pool, "Guarded").await.map_err(rows_error)?;
    let form = rows::form(&pool, &project, "Guarded", true, Some("203.0.113.7"))
        .await
        .map_err(rows_error)?;
    let domain = rows::domain(&pool, &project, rows::apex_of(guarded), true)
        .await
        .map_err(rows_error)?;
    rows::form_domain(&pool, &project, &domain, &form.id, guarded)
        .await
        .map_err(rows_error)?;
    for (peer, title) in [([203, 0, 113, 7], "Guarded"), ([198, 51, 100, 9], guarded)] {
        let mut asked = request(Method::GET, "/", &[("host", guarded)])?;
        asked
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from((peer, 51234))));
        let answer = send(router, asked).await?;
        assert!(
            answer.body.contains(&format!("<title>{title}</title>")),
            "{title}: {}",
            answer.body
        );
    }

    // The CRUD API tells callers apart from Node's tables: one with no
    // credentials reads nothing.
    let query = json!({"query": {}, "select": {}, "skip": 0, "limit": 10});
    let anonymous = post_json(router, "/api/monitor/get-list", &query, &own).await?;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    assert!(
        anonymous
            .body
            .contains("Authenticated user or a valid API key is needed to read record of Monitor."),
        "{}",
        anonymous.body
    );
    assert!(!anonymous.body.contains("\"data\""), "{}", anonymous.body);
    // A table this server does not serve yet answers so on its CRUD routes.
    let not_served = post_json(router, "/api/ai-run/get-list", &query, &own).await?;
    assert_eq!(not_served.status, 400, "{}", not_served.body);
    assert_eq!(
        not_served.json()?,
        json!({"message": "AI Run is not served by this OneUptime server yet."})
    );
    // A table served in part answers so on the routes of the operations it
    // is not served for, and on the others as their routes do.
    let counted = post_json(router, "/api/ai-conversation/count", &query, &own).await?;
    assert_eq!(counted.status, 400, "{}", counted.body);
    assert_eq!(
        counted.json()?,
        json!({"message": "AI Conversation is not served by this OneUptime server yet."})
    );
    let listed = post_json(router, "/api/ai-conversation/get-list", &query, &own).await?;
    assert_eq!(listed.status, 401, "{}", listed.body);

    // The incidents' own routes are Node's, under /api, on Node's tables:
    // one with no credentials counts no active incident.
    let across = [
        ("host", "oneuptime.example.com"),
        (HEADER_MULTI_TENANT, "true"),
    ];
    let active = post_json(router, "/api/incident/active/count", &json!({}), &across).await?;
    assert_eq!(active.status, 401, "{}", active.body);
    assert!(!active.body.contains("count"), "{}", active.body);

    // The AI routes are Node's, under /api: a project's AI usage is read by
    // no one who says who they are not, and investigation rules' old route
    // is gone, naming the AI rules that replaced them.
    let usage = post_json(router, "/api/ai/daily-usage", &json!({}), &own).await?;
    assert_eq!(usage.status, 401, "{}", usage.body);
    assert!(!usage.body.contains("tokensUsed"), "{}", usage.body);
    let retired = post_json(router, "/api/ai-investigation-rule", &json!({}), &own).await?;
    assert_eq!(retired.status, 410, "{}", retired.body);
    assert!(
        retired.body.contains("/api/auto-remediation-rule"),
        "{}",
        retired.body
    );

    // The platform's routes are Node's, under /api, on Node's tables: a form
    // that is not there is not found, and a route this server does not
    // serve yet refuses, saying so, as Node's badge answers what it cannot
    // draw.
    let share_key = "6f1c2d3e-4a5b-4c6d-8e7f-9a0b1c2d3e4f";
    let form = get(
        router,
        &format!("/api/form/public/{share_key}/sign-in-state"),
        &own,
    )
    .await?;
    assert_eq!(form.status, 404, "{}", form.body);
    let badge = get(
        router,
        &format!("/api/data-observability/data-products/{share_key}/badge?token=t"),
        &own,
    )
    .await?;
    assert_eq!(badge.status, 500, "{}", badge.body);
    assert_eq!(badge.body, DATA_PRODUCT_BADGE_NOT_SERVED);
    // A platform route under the path of a table this server does not serve
    // yet answers so, as the table's CRUD routes do.
    let rotate = post_json(
        router,
        &format!("/api/security-blocklist-feed/{share_key}/rotate-secret"),
        &json!({}),
        &own,
    )
    .await?;
    assert_eq!(rotate.status, 400, "{}", rotate.body);
    assert_eq!(
        rotate.json()?,
        json!({"message": "Blocklist Feed is not served by this OneUptime server yet."})
    );

    // The core domain's routes are mounted under /api and /ip-whitelist on
    // PgCoreStore and Valkey: unauthenticated project listing is refused (401),
    // while public /ip-whitelist answers 200.
    let ip_whitelist = get(router, "/ip-whitelist", &own).await?;
    assert_eq!(ip_whitelist.status, 200, "{}", ip_whitelist.body);
    let user_projects =
        post_json(router, "/api/project/list-user-projects", &json!({}), &own).await?;
    assert_eq!(user_projects.status, 401, "{}", user_projects.body);

    // The analytics routes are under /api, where Node's BaseAPI mounts
    // TelemetryAPI: one who says who they are not reads no log attributes.
    let attributes = post_json(
        router,
        "/api/telemetry/logs/get-attributes",
        &json!({}),
        &own,
    )
    .await?;
    assert_eq!(attributes.status, 401, "{}", attributes.body);
    assert_eq!(
        attributes.json()?["message"],
        "Authentication required. Please sign in to access this resource."
    );

    // The workers' queue size is read at the path a probe posts its own to.
    let queue = get(router, "/metrics/queue-size", &own).await?;
    assert_eq!(queue.status, 200, "{}", queue.body);
    let probe = post_json(router, "/metrics/queue-size", &json!({}), &own).await?;
    assert_eq!(probe.status, 400, "{}", probe.body);
    assert_eq!(probe.json()?["message"], MISSING_PROBE_ID_OR_KEY_MESSAGE);

    // Other tools' agents send telemetry with the keys people create in
    // OneUptime: one that is not there is refused.
    let unknown = [("x-oneuptime-service-token", "no-such-key")];
    let loki = post_json(router, "/telemetry/loki/api/v1/push", &json!({}), &unknown).await?;
    assert_eq!(loki.status, 401, "{}", loki.body);

    // Session replay routes are mounted on PostgreSQL policies, Valkey,
    // ou-blob, ClickHouse and the image's BrowserRecorder bundle.
    let replay_config = get(router, "/session-replay/v1/config", &unknown).await?;
    assert_eq!(replay_config.status, 401, "{}", replay_config.body);
    let replay_loader = get(router, "/session-replay/v1/recorder.js", &own).await?;
    assert_eq!(replay_loader.status, 404, "{}", replay_loader.body);

    // ServerMonitorIngest and IncomingRequestIngest are mounted on PostgreSQL
    // Monitor rows: unknown secret keys are refused with Node's response.
    let server_verify = get(
        router,
        "/server-monitor/secret-key/verify/no-such-monitor-key",
        &own,
    )
    .await?;
    assert_eq!(server_verify.status, 400, "{}", server_verify.body);
    assert_eq!(
        server_verify.json()?,
        json!({"error": "Monitor not found."})
    );
    let incoming_req = get(router, "/incoming-request/no-such-monitor-key", &own).await?;
    assert_eq!(incoming_req.status, 200, "{}", incoming_req.body);
    assert_eq!(incoming_req.json()?, json!({}));

    // The Admin Dashboard's page is refused to a member who is signed in,
    // their session read from the database with the installation's key.
    let store = identity_store(pool.clone());
    let member = "0d3c1e2f-4a5b-4c6d-8e7f-9a0b1c2d3e4f";
    store
        .upsert_user(UserRecord {
            id: member.into(),
            email: "member@example.com".into(),
            name: "Member".into(),
            timezone: None,
            clock_format: None,
            profile_pic_id: None,
            password_hash: String::new(),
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
    let session = store.create_session(member, true, None, None).await?.id;
    let claims = UserSessionClaims {
        user_id: member.into(),
        email: "member@example.com".into(),
        name: "Member".into(),
        timezone: None,
        is_master_admin: false,
        is_global_login: true,
        session_id: session,
        signed_in_at: None,
        last_active_at: None,
    };
    let key = token_signing_key(&pool, &env).await?;
    let token = JsonWebToken::sign_user_login_token(&key, &claims, 900, None)?;
    let cookie = format!("user-token={token}");
    let signed_in = [own[0], ("cookie", cookie.as_str())];
    let refused = get(router, "/admin/users", &signed_in).await?;
    assert_eq!(refused.status, 422);
    assert_eq!(
        refused.json()?,
        json!({ "message": NOT_A_MASTER_ADMIN_MESSAGE })
    );
    assert_eq!(get(router, "/admin/users", &own).await?.status, 200);

    // Inline Markdown images resolve from PostgreSQL's `File` table via
    // `PgMarkdownFilesResolver` on `/api/<model>/:id/markdown-files`.
    let admin_id = "1d3c1e2f-4a5b-4c6d-8e7f-9a0b1c2d3e4f";
    store
        .upsert_user(UserRecord {
            id: admin_id.into(),
            email: "admin-md@example.com".into(),
            name: "Admin".into(),
            timezone: None,
            clock_format: None,
            profile_pic_id: None,
            password_hash: String::new(),
            password_salt: None,
            is_password_generated: false,
            is_email_verified: true,
            is_blocked: false,
            is_master_admin: true,
            enable_two_factor_auth: false,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;
    let admin_session = store.create_session(admin_id, true, None, None).await?.id;
    let admin_claims = UserSessionClaims {
        user_id: admin_id.into(),
        email: "admin-md@example.com".into(),
        name: "Admin".into(),
        timezone: None,
        is_master_admin: true,
        is_global_login: true,
        session_id: admin_session,
        signed_in_at: None,
        last_active_at: None,
    };
    let admin_token = JsonWebToken::sign_user_login_token(&key, &admin_claims, 900, None)?;
    let admin_cookie = format!("user-token={admin_token}");
    let png_bytes: &[u8] = &[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x01, 0x02];
    let file_id = "2d3c1e2f-4a5b-4c6d-8e7f-9a0b1c2d3e4f";
    let template_id = "3d3c1e2f-4a5b-4c6d-8e7f-9a0b1c2d3e4f";
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "version", "file", "name", "fileType", "slug", "isPublic", "imageAccessToken", "projectId") VALUES ($1::uuid, 1, $2, 'shot.png', 'image/png', 'shot-png', false, 'ab12cd34', $3::uuid)"#,
    )
    .bind(file_id)
    .bind(png_bytes)
    .bind(&project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentNoteTemplate" ("_id", "version", "projectId", "note", "templateName", "templateDescription") VALUES ($1::uuid, 1, $2::uuid, 'See ![shot](/file/image/access-token/ab12cd34)', 'Inline Note', 'Desc')"#,
    )
    .bind(template_id)
    .bind(&project)
    .execute(&pool)
    .await?;
    let md_files = get(
        router,
        &format!("/api/incident-note-template/{template_id}/markdown-files"),
        &[own[0], ("cookie", admin_cookie.as_str())],
    )
    .await?;
    assert_eq!(md_files.status, 200, "{}", md_files.body);
    let md_json = md_files.json()?;
    assert_eq!(md_json["files"][0]["token"], "ab12cd34");
    assert_eq!(md_json["files"][0]["name"], "shot.png");
    assert_eq!(md_json["files"][0]["contentType"], "image/png");
    assert_eq!(md_json["leftOut"], json!([]));

    assert_eq!(accounts.header("x-content-type-options"), "nosniff");
    let unknown = get(router, "/api/nothing-here", &own).await?;
    assert_eq!(unknown.status, 404);
    assert_eq!(
        unknown.header("cache-control"),
        "no-store, no-cache, must-revalidate"
    );
    let patched = send(router, request(Method::PATCH, "/status/database", &own)?).await?;
    assert_eq!(patched.status, 405);
    let unknown_method = send(router, request(Method::PATCH, "/accounts/register", &own)?).await?;
    assert_eq!(unknown_method.status, 404);
    let font = get(
        router,
        "/oneuptime-assets/fonts/inter/inter-latin.0123456789.woff2",
        &[],
    )
    .await?;
    assert_eq!(font.status, 200);
    // A docs address without its language is sent to the English page.
    let docs = get(router, "/docs/introduction/getting-started", &own).await?;
    assert_eq!(docs.status, 301);
    let english = get(router, "/docs/en/introduction/getting-started", &own).await?;
    assert_eq!(english.status, 200);
    // Drawn with the image's strings, linking the image's built stylesheet.
    assert!(english
        .body
        .contains(r#"<h1 class="docs-title">Getting started</h1>"#));
    assert!(english
        .body
        .contains("/docs/tailwind/tailwind.0123456789ab.css"));
    let reference = get(router, "/reference", &own).await?;
    assert_ne!(reference.status, 404);
    let spec = get(router, "/api/openapi/spec", &own).await?;
    assert_eq!(spec.status, 200);
    // The jobs that run as the server starts may be queued already.
    let queue = get(router, "/worker/metrics/queue-size", &[]).await?;
    assert!(queue.json()?["queueSize"].is_u64(), "{}", queue.body);
    // /status/health runs live PgInstallationHealthFindings rather than returning unknown.
    let health = get(router, "/status/health", &[]).await?;
    assert_eq!(health.status, 200, "{}", health.body);
    assert_eq!(health.json()?, json!({"status": "ok"}));

    // App-level admin & fleet routes (ou-admin) behind PgAuthResolver.
    let probe_sched = get(router, "/metrics/probe-scheduling", &own).await?;
    assert_eq!(probe_sched.status, 200, "{}", probe_sched.body);
    assert!(
        probe_sched.json()?["probesTotal"].is_u64(),
        "{}",
        probe_sched.body
    );
    let admin_headers = [own[0], ("cookie", admin_cookie.as_str())];
    assert_eq!(get(router, "/api/admin/health", &own).await?.status, 401);
    assert_eq!(
        get(router, "/api/admin/health", &signed_in).await?.status,
        422
    );
    let admin_health = get(router, "/api/admin/health", &admin_headers).await?;
    assert_eq!(admin_health.status, 200, "{}", admin_health.body);
    let admin_health_json = admin_health.json()?;
    assert_eq!(admin_health_json["postgres"]["reachable"], json!(true));
    assert_eq!(admin_health_json["clickhouse"]["reachable"], json!(true));
    assert_eq!(admin_health_json["valkey"]["reachable"], json!(true));
    assert_eq!(
        get(router, "/api/admin/health/doctor", &admin_headers)
            .await?
            .status,
        200
    );
    let admin_cfg = get(router, "/api/admin/configuration", &admin_headers).await?;
    assert_eq!(admin_cfg.status, 200, "{}", admin_cfg.body);
    assert!(!admin_cfg.body.contains(CLUSTER), "secret must be redacted");
    assert_eq!(
        get(router, "/api/admin/log-level", &admin_headers)
            .await?
            .status,
        200
    );
    assert_eq!(
        get(router, "/api/admin/self-monitoring", &admin_headers)
            .await?
            .status,
        200
    );

    // Notification routes (ou-notifications) on PgWhatsAppStatusStore, Valkey & AuthResolverSessions.
    assert_eq!(
        post_json(router, "/api/admin/email/send-test", &json!({}), &own)
            .await?
            .status,
        401
    );
    assert_eq!(
        post_json(router, "/api/admin/email/send-test", &json!({}), &signed_in)
            .await?
            .status,
        422
    );
    let wa_hook = post_json(
        router,
        "/api/notification/whatsapp/webhook",
        &json!({}),
        &own,
    )
    .await?;
    assert_eq!(wa_hook.status, 400, "{}", wa_hook.body);
    let email_ev = post_json(
        router,
        "/api/notification/email/events/unknown-provider",
        &json!({}),
        &own,
    )
    .await?;
    assert_eq!(email_ev.status, 404, "{}", email_ev.body);
    assert_eq!(
        email_ev.json()?,
        json!({"error": "unknown email event provider"})
    );

    // MCP routes (ou-mcp) on PostgreSQL stores & OAuth 2.1 discovery metadata.
    let mcp_health = get(router, "/mcp/health", &own).await?;
    assert_eq!(mcp_health.status, 200, "{}", mcp_health.body);
    let prm = get(router, "/.well-known/oauth-protected-resource", &own).await?;
    assert_eq!(prm.status, 200, "{}", prm.body);
    assert_eq!(
        prm.json()?["resource"],
        json!("http://oneuptime.example.com/mcp")
    );
    let asm = get(router, "/.well-known/oauth-authorization-server", &own).await?;
    assert_eq!(asm.status, 200, "{}", asm.body);
    let mcp_unauth = post_json(
        router,
        "/mcp",
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "count_labels", "arguments": {}}}),
        &[own[0], ("accept", "application/json")],
    )
    .await?;
    assert_eq!(mcp_unauth.status, 401, "{}", mcp_unauth.body);

    // Workflow routes (ou-workflow) on PgWorkflowStore, Valkey & PgAuthResolver.
    let wf_schema = get(router, "/workflow/model-schema/Incident", &own).await?;
    assert_eq!(wf_schema.status, 200, "{}", wf_schema.body);
    let wf_run = post_json(
        router,
        "/workflow/manual/run/00000000-0000-0000-0000-000000000001",
        &json!({}),
        &own,
    )
    .await?;
    assert_eq!(wf_run.status, 401, "{}", wf_run.body);

    // Runbook routes (ou-runbook) on PgRunbookServerState, PgAuthResolver & Valkey.
    let rb_run = post_json(
        router,
        "/runbook/run/00000000-0000-0000-0000-000000000001",
        &json!({}),
        &own,
    )
    .await?;
    assert_eq!(rb_run.status, 401, "{}", rb_run.body);
    let rb_webhook_get = get(
        router,
        "/runbook/webhook/00000000-0000-0000-0000-000000000001/secret",
        &own,
    )
    .await?;
    assert_eq!(rb_webhook_get.status, 405, "{}", rb_webhook_get.body);
    let runner_hb = post_json(router, "/runner-ingest/heartbeat", &json!({}), &own).await?;
    assert_eq!(runner_hb.status, 400, "{}", runner_hb.body);

    // OTLP, secondary telemetry & source maps routes (ou-telemetry & ou-ingest).
    let unknown_token = [("x-oneuptime-token", "no-such-key")];
    let otlp_validate = get(router, "/otlp/v1/validate", &unknown_token).await?;
    assert_eq!(otlp_validate.status, 401, "{}", otlp_validate.body);
    let telemetry_otlp = get(router, "/telemetry/otlp/v1/validate", &unknown_token).await?;
    assert_eq!(telemetry_otlp.status, 401, "{}", telemetry_otlp.body);
    let fluent = post_json(router, "/fluentd/v1/logs", &json!({}), &unknown_token).await?;
    assert_eq!(fluent.status, 401, "{}", fluent.body);
    let telemetry_queue = get(router, "/telemetry/metrics/queue-size", &own).await?;
    assert_eq!(telemetry_queue.status, 200, "{}", telemetry_queue.body);
    let sm_upload = post_json(router, "/source-maps/v1/upload", &json!({}), &unknown_token).await?;
    assert_eq!(sm_upload.status, 401, "{}", sm_upload.body);
    // The live updates' socket opens a session, as engine.io's polling does.
    let socket = get(router, "/realtime/socket/?EIO=4&transport=polling", &[]).await?;
    assert_eq!(socket.status, 200, "{}", socket.body);
    assert!(
        socket.body.starts_with("0{") && socket.body.contains("\"sid\""),
        "{}",
        socket.body
    );
    let install = get(router, "/install/nothing", &[]).await?;
    assert_eq!(install.status, 404);
    let identity = post_json(router, "/api/identity/login", &json!({}), &own).await?;
    assert_ne!(identity.status, 404);
    // The emails a caller names the address of are counted in Valkey, to the
    // limits the environment sets: here one password reset an hour for an
    // address no other run names.
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let address = format!(
        "reset-{}-{}@example.com",
        std::process::id(),
        nanos.as_nanos()
    );
    let reset = json!({ "data": { "email": address } });
    let first = post_json(router, "/api/identity/forgot-password", &reset, &own).await?;
    assert_eq!(first.status, 200, "{}", first.body);
    let again = post_json(router, "/api/identity/forgot-password", &reset, &own).await?;
    assert_eq!(again.status, 429, "{}", again.body);
    let refusal = MessageKind::PasswordReset.address_refusal();
    assert_eq!(again.json()?, json!({ "error": refusal }));
    let retry_after: u64 = again.header("retry-after").parse()?;
    assert!((1..=3600).contains(&retry_after), "{retry_after}");
    let wire = encode_cluster_key_header_value(CLUSTER)?;
    let certificates = post_json(
        router,
        "/api/ingress/certificates",
        &json!({"set": "primary-host"}),
        &[(CLUSTER_KEY_HEADER, wire.as_str())],
    )
    .await?;
    assert_eq!(certificates.status, 200);
    assert!(
        certificates.body.ends_with("\"count\":0}\n"),
        "{}",
        certificates.body
    );
    for path in [
        "/status/database",
        "/status/global-cache",
        "/status/analytics-database",
    ] {
        assert_eq!(get(router, path, &[]).await?.status, 200, "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn what_lacks_a_store_or_a_file_is_not_mounted() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    // No Valkey, a HOST no passkey can be named for, an image without the docs' sidebar,
    // and billing on (the cloud's Tag Manager setting is read).
    let without_valkey: Vec<(String, String)> = services
        .pairs
        .iter()
        .filter(|(name, _)| !name.starts_with("VALKEY_"))
        .cloned()
        .chain([
            ("HOST".to_string(), "localhost".to_string()),
            ("BILLING_ENABLED".to_string(), "true".to_string()),
            // Billing needs the Enterprise Edition, which this build has not.
            (
                "ALLOW_BILLING_WITHOUT_ENTERPRISE".to_string(),
                "true".to_string(),
            ),
        ])
        .collect();
    let empty = tempfile::tempdir()?;
    let server = compose(
        &EnvSource::from_pairs(without_valkey),
        empty.path(),
        Vec::new(),
    )
    .await?;
    let mounts = mounted(&server).await?;
    let lacking: Vec<&str> = mounts.not_mounted.iter().map(|n| n.lacks).collect();
    assert!(lacking
        .iter()
        .any(|lacks| lacks.starts_with("a Valkey (VALKEY_HOST): the passkey")));
    assert!(lacking
        .iter()
        .any(|lacks| lacks.starts_with("a Valkey (VALKEY_HOST): the wrong cluster keys")));
    assert!(lacking
        .iter()
        .any(|lacks| lacks.starts_with("the docs' sidebar")));
    assert!(lacking
        .iter()
        .any(|lacks| lacks.starts_with("a Valkey (VALKEY_HOST): the aggregates' cache")));
    assert!(lacking
        .iter()
        .any(|lacks| lacks.starts_with("a Valkey (VALKEY_HOST): the reauthentication prompts")));
    assert!(lacking
        .iter()
        .any(|lacks| lacks.starts_with("a Valkey (VALKEY_HOST): which runs of the jobs")));
    assert!(lacking
        .iter()
        .any(|lacks| lacks.starts_with("a Valkey (VALKEY_HOST): the live updates")));
    assert!(lacking.contains(&ou_app::ingest::COMPATIBLE_LACKS));
    assert!(lacking.contains(&ou_app::ingest::SESSION_REPLAY_LACKS));
    assert!(lacking.contains(&ou_app::ingest::OTLP_LACKS));
    assert!(lacking.contains(&ou_app::ingest::SECONDARY_LACKS));
    assert!(lacking.contains(&ou_app::ingest::SOURCE_MAPS_LACKS));
    assert!(lacking
        .iter()
        .any(|lacks| lacks.starts_with("a Valkey (VALKEY_HOST): wrong-cluster-key")));
    assert!(lacking
        .iter()
        .any(|lacks| lacks.starts_with("a Valkey (VALKEY_HOST): the MCP request")));
    assert!(lacking
        .iter()
        .any(|lacks| lacks.starts_with("a Valkey (VALKEY_HOST): workflow approvals")));
    assert!(lacking
        .iter()
        .any(|lacks| lacks.starts_with("a Valkey (VALKEY_HOST): runbook webhook")));
    // Monitor ingest mounts on PostgreSQL alone, even without Valkey.
    assert!(mounts.mounted.iter().any(|mount| mount
        .router
        .starts_with("ou_ingest::monitor_ingest::router")));
    // The AI routes need no Valkey: each check sums the AI Logs. Charging
    // for AI credits waits for a payment provider.
    assert!(mounts
        .mounted
        .iter()
        .any(|mount| mount.router.starts_with("ou_ai::build_router")));
    assert!(lacking
        .iter()
        .any(|lacks| lacks.starts_with("an ou_ai::billing::AiCreditCharger")));
    // Without the background jobs, the queue sizes are read from the queue.
    let sizes = get(&server.router, "/metrics/queue-size", &[]).await?;
    assert_eq!(sizes.json()?, json!({"queueSize": 0}));

    let files = image()?;
    write(files.path(), "app/FeatureSet/Docs/nav.json", "not json")?;
    let bad_host = services.env(&[("HOST", "exa mple.com")]);
    let server = compose(&bad_host, files.path(), Vec::new()).await?;
    let mounts = mounted(&server).await?;
    assert!(mounts
        .not_mounted
        .iter()
        .any(|n| n.lacks == "a HOST a passkey's relying party can be named for"));

    // A worker mounts no frontend: what no route takes is Node's 404.
    let worker = compose(
        &services.env(&[("APP_ROLE", "worker")]),
        files.path(),
        Vec::new(),
    )
    .await?;
    let mounts = mounted(&worker).await?;
    assert!(mounts
        .mounted
        .iter()
        .all(|m| !m.router.starts_with("ou_app::frontend")));
    let unrouted = get(&worker.router, "/dashboard", &[]).await?;
    assert_eq!(unrouted.status, 404);
    assert_eq!(
        unrouted.json()?,
        json!({"message": "Page not found - /dashboard"})
    );
    // The queues' backlog is read with GET alone.
    let posted = post_json(&worker.router, "/metrics/queue-size", &json!({}), &[]).await?;
    assert_eq!(
        posted.json()?,
        json!({"message": "Page not found - /metrics/queue-size"})
    );

    // Every role answers the backlog of the queues it takes jobs from at the
    // root, as Node's App does before any feature set; the workers' own path
    // is the Workers feature set's.
    let ingest = compose(
        &services.env(&[("APP_ROLE", "ingest")]),
        files.path(),
        Vec::new(),
    )
    .await?;
    let mounts = mounted(&ingest).await?;
    assert!(mounts
        .mounted
        .iter()
        .any(|m| m.feature_set.is_none() && m.router.contains("/metrics/queue-size")));
    let size = get(&ingest.router, "/metrics/queue-size", &[]).await?;
    assert!(size.json()?["queueSize"].is_u64(), "{}", size.body);
    let workers_size = get(&ingest.router, "/worker/metrics/queue-size", &[]).await?;
    assert_eq!(workers_size.status, 404, "{}", workers_size.body);
    Ok(())
}

#[tokio::test]
async fn the_routes_wait_for_the_installation_s_key() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    // A database without Node's tables: the signing key cannot be kept yet.
    let Some(admin) = ou_testkit::service_url("OU_TEST_PG_URL")? else {
        return Ok(());
    };
    let bare = ou_testkit::TestPgDatabase::create_on(&admin, None).await?;
    let mut pairs = services.pairs.clone();
    pairs.retain(|(name, _)| !name.starts_with("DATABASE_"));
    pairs.extend(crate::support::postgres_pairs(bare.url())?);
    pairs.push((
        "ENCRYPTION_SECRET".into(),
        "please-change-this-to-random-value".into(),
    ));
    let files = image()?;
    let server = compose(&EnvSource::from_pairs(pairs), files.path(), Vec::new()).await?;
    assert!(server
        .routes
        .mounted_within(Duration::from_millis(300))
        .await
        .is_none());
    let router = &server.router;
    let info = get(router, "/api/runtime-info", &[]).await?.json()?;
    assert_eq!(info["routesMounted"], false);
    let ready = get(router, "/status/ready", &[]).await?;
    assert_eq!(ready.status, 503);
    let page = get(router, "/accounts", &[]).await?;
    assert_eq!(page.status, 503);
    Ok(())
}

#[tokio::test]
async fn routes_not_mounted_yet_answer_503() -> TestResult {
    let env = EnvSource::new();
    let routes = Routes::default();
    assert!(routes.mounts().is_none());
    let early = get(&routes.router(), "/anything", &[]).await?;
    assert_eq!(
        (early.status.as_u16(), early.header("retry-after")),
        (503, "5")
    );
    let info = get(
        &runtime_info(routes, &config(&env)?),
        "/api/runtime-info",
        &[],
    )
    .await?
    .json()?;
    assert_eq!(info["routesMounted"], false);
    assert_eq!(info["mounted"], json!([]));
    Ok(())
}

#[tokio::test]
async fn a_datastore_the_role_cannot_use_stops_it() -> TestResult {
    let env = EnvSource::from_pairs([("VALKEY_HOST", "valkey.internal"), ("VALKEY_DB", "300")]);
    let config = config(&env)?;
    let inputs = ServerInputs {
        config: &config,
        env: &env,
        env_names: Vec::new(),
        runtime: RuntimeState::new("app", "OneUptime", "1.0.0", "abc"),
        files: AppFiles::from_env(&env),
        boot_steps: Vec::new(),
        boot_policy: BootPolicy::default(),
        datastore_wait: Duration::from_millis(10),
        health_interval: Duration::from_secs(5),
        enterprise: None,
    };
    assert!(format!("{inputs:?}").contains("ServerInputs"));
    let refused = ou_app::compose(inputs).await;
    assert!(matches!(refused, Err(AppError::Datastore(message)) if message.starts_with("Valkey")));
    Ok(())
}

#[tokio::test]
async fn billing_enabled_mounts_all_telemetry_ingest_routers_and_enforces_payg_admission(
) -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    let files = image()?;
    let enc_secret = "billing-ingest-test-encryption-secret";
    let env = services.env(&[
        ("APP_ROLE", "ingest"),
        ("HOST", "ingest.example.com"),
        ("ENCRYPTION_SECRET", enc_secret),
        ("BILLING_ENABLED", "true"),
        ("ALLOW_BILLING_WITHOUT_ENTERPRISE", "true"),
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free_m,price_free_y,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_m,price_growth_y,22,220,2,14",
        ),
    ]);
    let cfg = config(&env)?;
    let runtime = RuntimeState::new("app", "OneUptime", "1.0.0", "abc");
    runtime.gate().open();
    let server = ou_app::compose(ServerInputs {
        config: &cfg,
        env: &env,
        env_names: vec![
            "SUBSCRIPTION_PLAN_FREE".to_string(),
            "SUBSCRIPTION_PLAN_GROWTH".to_string(),
        ],
        runtime,
        files: AppFiles {
            root: files.path().to_path_buf(),
        },
        boot_steps: Vec::new(),
        boot_policy: BootPolicy {
            first_retry: Duration::from_millis(10),
            longest_retry: Duration::from_millis(20),
        },
        datastore_wait: Duration::from_secs(5),
        health_interval: Duration::from_millis(50),
        enterprise: None,
    })
    .await?;
    let mounts = mounted(&server).await?;
    let mounted_names: Vec<&str> = mounts.mounted.iter().map(|m| m.router).collect();
    for expected in [
        "ou_ingest::compatible::router",
        "ou_ingest::session_replay::router",
        "ou_telemetry::build_production_otlp_router",
        "ou_ingest::secondary::router",
        "ou_ingest::source_maps::router",
    ] {
        assert!(
            mounted_names.iter().any(|name| name.starts_with(expected)),
            "expected '{expected}' to mount with BILLING_ENABLED=true: {mounted_names:?}"
        );
    }
    assert!(
        mounts
            .not_mounted
            .iter()
            .all(|n| n.feature_set != Some(ou_config::FeatureSet::Telemetry)),
        "expected zero unmounted telemetry routers with BILLING_ENABLED=true: {:?}",
        mounts.not_mounted
    );

    // 1. Free-plan project without a payment method: PgBillingProjectAdmission refuses both
    // compatible ingest and OTLP with HTTP 402.
    let free_project = uuid::Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId")
           VALUES ($1, 1, 'Free Project', $2, 'price_free_m')"#,
    )
    .bind(free_project)
    .bind(format!("free-{}", free_project.simple()))
    .execute(&pool)
    .await?;
    let free_key = uuid::Uuid::new_v4().to_string();
    let free_hash = ou_crypto::legacy_hash_bare(&free_key.to_lowercase(), enc_secret);
    let free_sealed = ou_crypto::encrypt(&free_key, enc_secret);
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey"
           ("_id", "version", "projectId", "name", "secretKey", "secretKeyHash", "keyType", "isEnabled")
           VALUES ($1, 1, $2, 'Payg Free Key', $3, $4, 'Server', true)"#,
    )
    .bind(uuid::Uuid::new_v4())
    .bind(free_project)
    .bind(free_sealed)
    .bind(free_hash)
    .execute(&pool)
    .await?;

    let free_hdr = [("x-oneuptime-token", free_key.as_str())];
    let loki = post_json(
        &server.router,
        "/telemetry/loki/api/v1/push",
        &json!({"streams": []}),
        &free_hdr,
    )
    .await?;
    assert_eq!(loki.status, 402, "{}", loki.body);

    let otlp_logs = post_json(
        &server.router,
        "/otlp/v1/logs",
        &json!({"resourceLogs": []}),
        &free_hdr,
    )
    .await?;
    assert_eq!(otlp_logs.status, 402, "{}", otlp_logs.body);

    // 2. Paid Growth-plan project: PgBillingProjectAdmission admits both compatible ingest & OTLP.
    let paid_project = uuid::Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId")
           VALUES ($1, 1, 'Growth Project', $2, 'price_growth_m')"#,
    )
    .bind(paid_project)
    .bind(format!("growth-{}", paid_project.simple()))
    .execute(&pool)
    .await?;
    let paid_key = uuid::Uuid::new_v4().to_string();
    let paid_hash = ou_crypto::legacy_hash_bare(&paid_key.to_lowercase(), enc_secret);
    let paid_sealed = ou_crypto::encrypt(&paid_key, enc_secret);
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey"
           ("_id", "version", "projectId", "name", "secretKey", "secretKeyHash", "keyType", "isEnabled")
           VALUES ($1, 1, $2, 'Payg Paid Key', $3, $4, 'Server', true)"#,
    )
    .bind(uuid::Uuid::new_v4())
    .bind(paid_project)
    .bind(paid_sealed)
    .bind(paid_hash)
    .execute(&pool)
    .await?;

    let paid_hdr = [("x-oneuptime-token", paid_key.as_str())];
    let paid_validate = get(&server.router, "/otlp/v1/validate", &paid_hdr).await?;
    assert_eq!(paid_validate.status, 200, "{}", paid_validate.body);
    let paid_loki = post_json(
        &server.router,
        "/telemetry/loki/api/v1/push",
        &json!({"streams": []}),
        &paid_hdr,
    )
    .await?;
    assert_eq!(paid_loki.status, 204, "{}", paid_loki.body);

    Ok(())
}
