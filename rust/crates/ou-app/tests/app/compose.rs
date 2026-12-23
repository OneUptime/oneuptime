//! The composed server role: its datastores, its boot, and the routers of its
//! feature sets, at Node's paths, behind Node's middleware.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ConnectInfo;
use axum::http::{Method, StatusCode};
use ou_app::features::{runtime_info, MasterAdmins, Routes};
use ou_app::frontend::page::{Slot, FORM_DOMAIN_PAGE_FILE};
use ou_app::keys::token_signing_key;
use ou_app::{AppError, AppFiles, BootPolicy, BootStep, ServerInputs};
use ou_auth::crypto_tokens::{JsonWebToken, UserSessionClaims};
use ou_auth::message_limits::MessageKind;
use ou_auth::store::{IdentityStore, UserRecord};
use ou_base_api::InMemoryAuthResolver;
use ou_config::EnvSource;
use ou_frontend_host::spa::NOT_A_MASTER_ADMIN_MESSAGE;
use ou_frontend_host::testing::rows;
use ou_http_kit::cluster_key::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use ou_ingest::probe_ingest::MISSING_PROBE_ID_OR_KEY_MESSAGE;
use ou_runtime::RuntimeState;
use ou_wire::HEADER_MULTI_TENANT;
use serde_json::{json, Value};

use crate::support::{
    compose, config, get, identity_store, image, master_admin_cookie, mounted,
    on_a_stack_of_its_own, post_json, request, send, unreachable_pool, write, Answer, Services,
    TestResult, LIMIT, PLACEHOLDER,
};

const CLUSTER: &str = concat!("compose-test-", "cluster-key");
/// What a real install has beside its cluster key: an ENCRYPTION_SECRET and
/// a REGISTER_PROBE_KEY of its own (the installer, the quickstart and the
/// chart make them), never one the repository ships. OneUptime Health's
/// Environment configuration check finds a server without them something to
/// fix, so its `/status/health` is "degraded", as the Node release's was.
const ENCRYPTION_SECRET: &str = concat!("compose-test-", "encryption-secret");
const PROBE_KEY: &str = concat!("compose-test-", "probe-key");

/// What OneUptime Health finds to fix, by id, as the doctor reads it with
/// the cluster key (`POST /api/admin/health/doctor`).
async fn fixes_found(router: &axum::Router, host: &str) -> TestResult<Vec<String>> {
    fn fixes(value: &Value, found: &mut Vec<String>) {
        match value {
            Value::Object(entries) => {
                if entries.get("level") == Some(&json!("fix")) {
                    if let Some(id) = entries.get("id").and_then(Value::as_str) {
                        found.push(id.to_string());
                    }
                }
                entries.values().for_each(|value| fixes(value, found));
            }
            Value::Array(values) => values.iter().for_each(|value| fixes(value, found)),
            _ => {}
        }
    }
    let wire = encode_cluster_key_header_value(CLUSTER)?;
    let answer = post_json(
        router,
        "/api/admin/health/doctor",
        &json!({}),
        &[("host", host), (CLUSTER_KEY_HEADER, wire.as_str())],
    )
    .await?;
    let mut found = Vec::new();
    fixes(&answer.json()?, &mut found);
    found.sort();
    found.dedup();
    Ok(found)
}

/// What the machine the tests run on, or a freshly booted unconfigured test
/// instance, can legitimately have to fix: shared datastore headroom plus the
/// initial self-hosted server-setup & fresh-boot cron findings now surfaced on
/// `GET /status/health` after `A5-T1-05` attached all health sources before
/// snapshotting `StatusHealthReader`.
const EXPECTED_FRESH_TEST_FIXES: [&str; 6] = [
    "clickhouse-disk",
    "postgres-connections",
    "scheduled-job-not-running",
    "setup-email",
    "setup-https",
    "setup-signups",
];

/// `/status/health` matches OneUptime Health: "ok" when nothing needs fixing,
/// or "degraded" (503) when only expected shared-machine or fresh-test-instance
/// setup/scheduler findings are present; any unexpected finding fails, named.
async fn assert_health_ok(router: &axum::Router, host: &str, health: &Answer) -> TestResult {
    if health.status == 200 {
        assert_eq!(health.json()?, json!({"status": "ok"}));
        return Ok(());
    }
    let found = fixes_found(router, host).await?;
    let is_expected = |id: &String| EXPECTED_FRESH_TEST_FIXES.contains(&id.as_str());
    if !found.is_empty() && found.iter().all(is_expected) {
        assert_eq!(health.status, 503);
        assert_eq!(health.json()?, json!({"status": "degraded"}));
        return Ok(());
    }
    Err(format!(
        "/status/health answered {} {}: OneUptime Health finds to fix {found:?}",
        health.status, health.body
    )
    .into())
}

/// This process recorded, lately, that OneUptime is receiving data.
async fn receiving_is_recorded(pool: &sqlx::PgPool) -> TestResult {
    const LATELY_SQL: &str = r#"SELECT COUNT(*) FROM "InstanceReceivingPeriod"
        WHERE "lastReceivingAt" >= now() - interval '2 minutes'"#;
    for _ in 0..100 {
        if sqlx::query_scalar::<_, i64>(LATELY_SQL)
            .fetch_one(pool)
            .await?
            > 0
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err("no process recorded that OneUptime is receiving data".into())
}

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

/// The jobs `/api/runtime-info` says are not run here; an entry without the
/// issue that tracks its port is named `<job> (no issue)`.
fn unported_job_names(info: &Value) -> std::collections::BTreeSet<String> {
    info["unportedJobs"]
        .as_array()
        .map(|jobs| {
            jobs.iter()
                .map(|job| {
                    let name = job["jobName"].as_str().unwrap_or("?");
                    match job["issue"].as_u64() {
                        Some(_) => name.to_string(),
                        None => format!("{name} (no issue)"),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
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

/// Sets up the server's email in `GlobalConfig`, as an admin does. A server whose email is known
/// not to be set up refuses a password reset before it counts it (Node's
/// `ServerSendingStatus.isEmailKnownNotSetUp`), so the limits on resets are asked of one that can
/// send. No account has an address the tests reset, so nothing is sent.
async fn set_up_server_email(pool: &sqlx::PgPool) -> TestResult {
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Custom SMTP',
             "smtpHost" = 'smtp.test.local', "smtpPort" = 587,
             "smtpFromEmail" = 'alerts@example.com', "smtpFromName" = 'OneUptime'"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[test]
fn the_all_role_mounts_what_has_real_stores() -> TestResult {
    // On a thread with a stack of its own: the whole server's composition outgrew a test
    // thread's 2 MiB in an unoptimized build (#15124).
    on_a_stack_of_its_own(the_all_role_mounts_what_has_real_stores_on_its_stack)
}

async fn the_all_role_mounts_what_has_real_stores_on_its_stack() -> TestResult {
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
        ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
        ("REGISTER_PROBE_KEY", PROBE_KEY),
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

    // What the server runs is told to master admins only, as the Admin Dashboard's health is:
    // nobody signed in is refused.
    let unsigned = get(router, "/api/runtime-info", &[]).await?;
    assert_eq!(
        (unsigned.status, unsigned.json()?["error"].clone()),
        (
            StatusCode::UNAUTHORIZED,
            json!("Unauthorized: Access token is required.")
        )
    );
    let admin = master_admin_cookie(&pool, &env).await?;
    let info = get(router, "/api/runtime-info", &[("cookie", admin.as_str())])
        .await?
        .json()?;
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
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_ai::build_app_pipelines_router")));
    // Its telemetry log is in a directory of TELEMETRY_WAL_DIR of its own, which a server that
    // starts once this one stops takes over (#14872).
    let wal_root = env
        .get("TELEMETRY_WAL_DIR")
        .ok_or("TELEMETRY_WAL_DIR is set")?;
    assert_eq!(
        server
            .routes
            .otlp_service()
            .ok_or("the OTLP service runs")?
            .wal_writer
            .wal()
            .config()
            .dir,
        std::path::Path::new(wal_root).join("replica-1")
    );
    // In Community Edition with PostgreSQL, ClickHouse, Valkey and the image's files,
    // ZERO core routers remain unmounted: only AI credit charging waits for Enterprise billing.
    let not_mounted_entries = info["notMounted"]
        .as_array()
        .ok_or("notMounted is an array")?;
    assert_eq!(
        not_mounted_entries.len(),
        1,
        "expected only AI_CHARGES_LACK in Community Edition notMounted, got: {not_mounted_entries:?}"
    );
    assert!(
        not_mounted_entries[0]["lacks"]
            .as_str()
            .is_some_and(|l| l.starts_with("an ou_ai::billing::AiCreditCharger")),
        "unexpected notMounted entry: {not_mounted_entries:?}"
    );
    // Every core worker job but those the not-ported register says are not run, and all
    // background queue consumers, are registered; those not run are named with their issue.
    assert_eq!(
        unported_job_names(&info),
        crate::not_ported::not_run_core_jobs(),
        "{info}"
    );
    for queue_name in [
        "MarketingEvent",
        "AuditLogWrite",
        "RecordCreatedFollowUp",
        "AIInvestigation",
        "Telemetry",
        "MonitorIngest",
        "TelemetryMonitorEvaluation",
        "Workflow",
        "Runbook",
    ] {
        assert!(
            info["queuesWorked"]
                .as_array()
                .is_some_and(|queues| queues.iter().any(|q| q == queue_name)),
            "expected {queue_name} in queuesWorked: {info}"
        );
    }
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
    // Previously NOT_SERVED tables (AIRun, AIConversation, etc.) are now served
    // directly by BaseApiRouter and enforce authentication (401, not 400).
    let ai_run_list = post_json(router, "/api/ai-run/get-list", &query, &own).await?;
    assert_eq!(ai_run_list.status, 401, "{}", ai_run_list.body);
    let counted = post_json(router, "/api/ai-conversation/count", &query, &own).await?;
    assert_eq!(counted.status, 401, "{}", counted.body);
    let listed = post_json(router, "/api/ai-conversation/get-list", &query, &own).await?;
    assert_eq!(listed.status, 401, "{}", listed.body);

    // AI pipeline routes on PgAiPipelinesStore are mounted under /api and enforce authentication.
    let chat_unauthenticated =
        post_json(router, "/api/ai-chat/send-message", &json!({}), &own).await?;
    assert_eq!(
        chat_unauthenticated.status, 401,
        "{}",
        chat_unauthenticated.body
    );
    assert!(
        chat_unauthenticated
            .body
            .contains("Authentication required"),
        "{}",
        chat_unauthenticated.body
    );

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
    // that is not there is not found, and so is a data product's badge that
    // no product's token opens (a wrong token is answered alike).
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
    assert_eq!(badge.status, 404, "{}", badge.body);
    assert_eq!(badge.body, "Not Found");
    // Security blocklist feed routes are now served directly (unauthenticated -> 401).
    let rotate = post_json(
        router,
        &format!("/api/security-blocklist-feed/{share_key}/rotate-secret"),
        &json!({}),
        &own,
    )
    .await?;
    assert_eq!(rotate.status, 401, "{}", rotate.body);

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
    // So is what the server runs.
    let not_told = get(router, "/api/runtime-info", &signed_in).await?;
    assert_eq!(
        (not_told.status, not_told.json()?["error"].clone()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!("Unauthorized: Only master admins can perform this action.")
        )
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
    assert_eq!(spec.json()?["openapi"], json!("3.0.0"));
    let spec_31 = get(router, "/api/openapi/spec?version=3.1", &own).await?;
    assert_eq!(spec_31.status, 200);
    assert_eq!(spec_31.json()?["openapi"], json!("3.1.0"));
    // Real SQL TelemetryException dashboard-summary route is mounted under /api (zero conflict with ou-ai).
    let exc_summary = post_json(
        router,
        "/api/telemetry-exception/dashboard-summary",
        &json!({}),
        &own,
    )
    .await?;
    assert_ne!(exc_summary.status, 404, "{}", exc_summary.body);
    // The jobs that run as the server starts may be queued already.
    let queue = get(router, "/worker/metrics/queue-size", &[]).await?;
    assert!(queue.json()?["queueSize"].is_u64(), "{}", queue.body);
    // It records that it receives data, from when its routes are mounted: the
    // time no process did is held against nobody's monitor.
    receiving_is_recorded(&pool).await?;
    // /status/health runs live PgInstallationHealthFindings rather than returning unknown.
    let health = get(router, "/status/health", &[]).await?;
    assert_health_ok(router, "oneuptime.example.com", &health).await?;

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
    // The docs tools read the image's docs, which /docs serves, without credentials (#14465).
    let search_docs = post_json(
        router,
        "/mcp",
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": "search_docs",
            "arguments": {"query": "getting started"},
        }}),
        &[("accept", "application/json")],
    )
    .await?;
    assert_eq!(search_docs.status, 200, "{}", search_docs.body);
    let search_docs = search_docs.json()?;
    let found = &search_docs["result"]["structuredContent"];
    assert_eq!(found["success"], true, "{search_docs}");
    assert_eq!(
        found["results"][0]["page"],
        json!("introduction/getting-started"),
        "{search_docs}"
    );
    assert_eq!(found["results"][0]["title"], json!("Getting started"));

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
    // address no other run names, on a server whose email is set up.
    set_up_server_email(&pool).await?;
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

/// A server left with the ENCRYPTION_SECRET the repository ships, outside
/// development, has something to fix: OneUptime Health finds
/// `shipped-encryption-secret`, and `/status/health` says it is degraded, as
/// Node's did. Its probe key is its own, so the secret alone does it.
#[test]
fn a_server_with_the_shipped_encryption_secret_answers_degraded() -> TestResult {
    // On a thread with a stack of its own: the whole server's composition outgrew a test
    // thread's 2 MiB in an unoptimized build (#15124).
    on_a_stack_of_its_own(a_server_with_the_shipped_encryption_secret_answers_degraded_on_its_stack)
}

async fn a_server_with_the_shipped_encryption_secret_answers_degraded_on_its_stack() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let files = image()?;
    let host = "oneuptime.example.com";
    let env = services.env(&[
        ("HOST", host),
        ("ONEUPTIME_SECRET", CLUSTER),
        ("ENCRYPTION_SECRET", "please-change-this-to-random-value"),
        ("REGISTER_PROBE_KEY", PROBE_KEY),
    ]);
    let server = compose(&env, files.path(), Vec::new()).await?;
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
    let health = get(router, "/status/health", &[]).await?;
    assert_eq!(health.status, 503, "{}", health.body);
    assert_eq!(health.json()?, json!({"status": "degraded"}));
    let found = fixes_found(router, host).await?;
    assert!(
        found.iter().any(|id| id == "shipped-encryption-secret"),
        "{found:?}"
    );
    assert!(
        !found.iter().any(|id| id == "shipped-probe-key"),
        "{found:?}"
    );
    Ok(())
}

#[tokio::test]
async fn what_lacks_a_store_or_a_file_is_not_mounted() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    // No Valkey (single-node mode), an image without the docs' sidebar, and
    // billing on (Community build has no payment provider).
    let without_valkey: Vec<(String, String)> = services
        .pairs
        .iter()
        .filter(|(name, _)| !name.starts_with("VALKEY_") && !name.starts_with("REDIS_"))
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
    // Without Valkey, EVERY core feature set still mounts using LocalCacheBackend!
    assert!(
        lacking.iter().all(|l| !l.contains("VALKEY_HOST")),
        "expected zero Valkey lacks in single-node mode: {lacking:?}"
    );
    // Only the missing docs sidebar file and Community Edition AI credit charger remain unmounted.
    assert_eq!(
        lacking.len(),
        2,
        "unexpected notMounted entries: {lacking:?}"
    );
    assert!(lacking
        .iter()
        .any(|lacks| lacks.starts_with("the docs' sidebar")));
    assert!(lacking
        .iter()
        .any(|lacks| lacks.starts_with("an ou_ai::billing::AiCreditCharger")));
    // Queue sizes work in single-node mode too.
    let sizes = get(&server.router, "/metrics/queue-size", &[]).await?;
    assert!(sizes.json()?["queueSize"].is_u64(), "{}", sizes.body);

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
    // Nobody can be told to be a master admin before the key is kept.
    let info = get(router, "/api/runtime-info", &[]).await?;
    assert_eq!(
        (info.status.as_u16(), info.header("retry-after")),
        (503, "5")
    );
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
    let info_router = runtime_info(routes.clone(), &config(&env)?);
    // Until the boot made the resolver that signs master admins in, nobody is told.
    let early_info = get(&info_router, "/api/runtime-info", &[]).await?;
    assert_eq!(
        (early_info.status.as_u16(), early_info.header("retry-after")),
        (503, "5")
    );
    // When PostgreSQL is unreachable, a master-admin JWT fails closed (#16093 / #16256)
    // instead of trusting the unverified JWT claim; non-master returns 422 and unsigned 401.
    let people = Arc::new(InMemoryAuthResolver::new("runtime-info-secret"));
    let admin_user_id = "8a3c1e2f-4a5b-4c6d-8e7f-9a0b1c2d3e4f";
    routes.answer_master_admins(MasterAdmins::new(people.clone(), unreachable_pool()?));
    let token = |is_master_admin: bool| {
        people.sign_user_jwt(&ou_base_api::UserSessionClaims {
            user_id: admin_user_id.into(),
            session_id: None,
            is_master_admin,
            exp: None,
        })
    };
    let admin = format!("Bearer {}", token(true)?);
    let fail_closed = get(
        &info_router,
        "/api/runtime-info",
        &[("authorization", admin.as_str())],
    )
    .await?;
    assert_eq!(
        fail_closed.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{}",
        fail_closed.body
    );
    let member = format!("Bearer {}", token(false)?);
    let refused = get(
        &info_router,
        "/api/runtime-info",
        &[("authorization", member.as_str())],
    )
    .await?;
    assert_eq!(
        refused.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        refused.body
    );
    let unsigned = get(&info_router, "/api/runtime-info", &[]).await?;
    assert_eq!(
        unsigned.status,
        StatusCode::UNAUTHORIZED,
        "{}",
        unsigned.body
    );

    // With a live PostgreSQL confirming `isMasterAdmin = true`, the master admin is told
    // that nothing is mounted yet, and revoking `isMasterAdmin` immediately refuses access.
    if let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? {
        let user_uuid = uuid::Uuid::parse_str(admin_user_id)?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isMasterAdmin")
               VALUES ($1, 1, 'runtime-info-admin@example.com', 'runtime-info-admin', TRUE)"#,
        )
        .bind(user_uuid)
        .execute(&pool)
        .await?;
        routes.answer_master_admins(MasterAdmins::new(people.clone(), pool.clone()));

        let ok_resp = get(
            &info_router,
            "/api/runtime-info",
            &[("authorization", admin.as_str())],
        )
        .await?;
        assert_eq!(ok_resp.status, StatusCode::OK, "{}", ok_resp.body);
        let info = ok_resp.json()?;
        assert_eq!(info["routesMounted"], false);
        assert_eq!(info["mounted"], json!([]));

        sqlx::query(r#"UPDATE "User" SET "isMasterAdmin" = FALSE WHERE "_id" = $1"#)
            .bind(user_uuid)
            .execute(&pool)
            .await?;
        let revoked = get(
            &info_router,
            "/api/runtime-info",
            &[("authorization", admin.as_str())],
        )
        .await?;
        assert_eq!(
            revoked.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{}",
            revoked.body
        );
    }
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
        migrations: None,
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
        migrations: None,
    })
    .await?;
    let mounts = mounted(&server).await?;
    assert!(
        server.routes.mqtt_broker().is_some(),
        "expected MQTT broker to mount when FeatureSet::Telemetry is enabled"
    );
    let metrics = get(
        &server.router,
        "/metrics",
        &[("host", "ingest.example.com")],
    )
    .await?;
    assert_eq!(metrics.status, 200, "{}", metrics.body);
    assert!(
        metrics.body.contains("oneuptime_telemetry_wal_"),
        "expected WAL metrics on /metrics: {}",
        metrics.body
    );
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

#[test]
fn single_node_zero_valkey_mode_mounts_every_feature_set_and_serves_live_requests() -> TestResult {
    // On a thread with a stack of its own: the whole server's composition outgrew a test
    // thread's 2 MiB in an unoptimized build (#15124).
    on_a_stack_of_its_own(
        single_node_zero_valkey_mode_mounts_every_feature_set_and_serves_live_requests_on_its_stack,
    )
}

async fn single_node_zero_valkey_mode_mounts_every_feature_set_and_serves_live_requests_on_its_stack(
) -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    let files = image()?;

    // Strip VALKEY_* and REDIS_* to run pure 3-container single-node mode (PostgreSQL + ClickHouse).
    let single_node_pairs: Vec<(String, String)> = services
        .pairs
        .iter()
        .filter(|(name, _)| !name.starts_with("VALKEY_") && !name.starts_with("REDIS_"))
        .cloned()
        .chain([
            ("HOST".to_string(), "single-node.example.com".to_string()),
            ("ONEUPTIME_SECRET".to_string(), CLUSTER.to_string()),
            (
                "ENCRYPTION_SECRET".to_string(),
                ENCRYPTION_SECRET.to_string(),
            ),
            ("REGISTER_PROBE_KEY".to_string(), PROBE_KEY.to_string()),
            (
                "PUBLIC_MESSAGE_RATE_LIMIT_PASSWORD_RESETS_PER_CONTACT".to_string(),
                "1".to_string(),
            ),
            (
                "PUBLIC_MESSAGE_RATE_LIMIT_PASSWORD_RESETS_PER_IP".to_string(),
                "100000".to_string(),
            ),
        ])
        .collect();
    let env = EnvSource::from_pairs(single_node_pairs);
    let server = compose(&env, files.path(), Vec::new()).await?;
    let mounts = mounted(&server).await?;
    let router = &server.router;

    // Wait for readiness probe to report 200 OK (no Valkey required).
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

    // Inspect /api/runtime-info, as a master admin: ZERO core routers unmounted, no unported
    // core job but those the not-ported register says are not run, all 6 consumers worked.
    let admin = master_admin_cookie(&pool, &env).await?;
    let info = get(router, "/api/runtime-info", &[("cookie", admin.as_str())])
        .await?
        .json()?;
    assert_eq!(info["role"], "all");
    assert_eq!(info["routesMounted"], true);
    let not_mounted_entries = info["notMounted"]
        .as_array()
        .ok_or("notMounted is an array")?;
    assert_eq!(
        not_mounted_entries.len(),
        1,
        "expected zero core routers in single-node notMounted (only AI_CHARGES_LACK): {not_mounted_entries:?}"
    );
    assert!(not_mounted_entries[0]["lacks"]
        .as_str()
        .is_some_and(|l| l.starts_with("an ou_ai::billing::AiCreditCharger")));
    assert_eq!(
        unported_job_names(&info),
        crate::not_ported::not_run_core_jobs(),
        "{info}"
    );
    for queue_name in [
        "MarketingEvent",
        "AuditLogWrite",
        "RecordCreatedFollowUp",
        "AIInvestigation",
        "Telemetry",
        "MonitorIngest",
        "TelemetryMonitorEvaluation",
        "Workflow",
        "Runbook",
    ] {
        assert!(
            info["queuesWorked"]
                .as_array()
                .is_some_and(|queues| queues.iter().any(|q| q == queue_name)),
            "expected {queue_name} in single-node queuesWorked: {info}"
        );
    }
    assert!(server.routes.otlp_service().is_some());
    assert!(mounts.mounted.len() >= 20, "{:?}", mounts.mounted);

    let own = [("host", "single-node.example.com")];

    // 1. Health & datastore status endpoints.
    let health = get(router, "/status/health", &own).await?;
    assert_health_ok(router, "single-node.example.com", &health).await?;
    for path in [
        "/status/database",
        "/status/global-cache",
        "/status/analytics-database",
    ] {
        assert_eq!(get(router, path, &own).await?.status, 200, "{path}");
    }

    // 2. Realtime Socket.IO over in-process Tokio broadcast bus.
    let socket = get(router, "/realtime/socket/?EIO=4&transport=polling", &own).await?;
    assert_eq!(socket.status, 200, "{}", socket.body);
    assert!(
        socket.body.starts_with("0{") && socket.body.contains("\"sid\""),
        "{}",
        socket.body
    );

    // 3. BaseAPI CRUD (including previously NOT_SERVED tables), Incidents, AI + AI Pipelines, Platform, Core, Analytics.
    let query = json!({"query": {}, "select": {}, "skip": 0, "limit": 10});
    assert_eq!(
        post_json(router, "/api/monitor/get-list", &query, &own)
            .await?
            .status,
        401
    );
    assert_eq!(
        post_json(router, "/api/ai-run/get-list", &query, &own)
            .await?
            .status,
        401
    );
    assert_eq!(
        post_json(router, "/api/ai-chat/send-message", &json!({}), &own)
            .await?
            .status,
        401
    );
    assert_eq!(get(router, "/ip-whitelist", &own).await?.status, 200);
    assert_eq!(
        post_json(
            router,
            "/api/telemetry/logs/get-attributes",
            &json!({}),
            &own
        )
        .await?
        .status,
        401
    );

    // 4. Status page feeds (RSS, maintenance.ics, llms.txt) on a seeded PostgreSQL status page.
    let rows_err = |e: Box<dyn std::error::Error>| e.to_string();
    let project = rows::project(&pool, "FeedProj").await.map_err(rows_err)?;
    let status_page_id = rows::status_page(
        &pool,
        &project,
        &ou_frontend_host::testing::Page::titled("Single Node Status", "All systems nominal"),
    )
    .await
    .map_err(rows_err)?;
    let sp_host = "status.single-node.test";
    let domain = rows::domain(&pool, &project, rows::apex_of(sp_host), true)
        .await
        .map_err(rows_err)?;
    rows::status_page_domain(&pool, &project, &domain, &status_page_id, sp_host, true)
        .await
        .map_err(rows_err)?;

    let rss = get(router, "/rss", &[("host", sp_host)]).await?;
    assert_eq!(rss.status, 200, "{}", rss.body);
    assert!(rss.header("content-type").contains("application/rss+xml"));
    assert!(rss.body.contains("<rss"), "{}", rss.body);

    let ics = get(router, "/maintenance.ics", &[("host", sp_host)]).await?;
    assert_eq!(ics.status, 200, "{}", ics.body);
    assert!(ics.header("content-type").contains("text/calendar"));
    assert!(ics.body.contains("BEGIN:VCALENDAR"), "{}", ics.body);

    let llms = get(router, "/llms.txt", &[("host", sp_host)]).await?;
    assert_eq!(llms.status, 200, "{}", llms.body);
    assert!(llms.header("content-type").contains("text/plain"));
    assert!(llms.body.contains("Single Node Status"), "{}", llms.body);

    let preview_rss = get(router, &format!("/status-page/{status_page_id}/rss"), &own).await?;
    assert_eq!(preview_rss.status, 200, "{}", preview_rss.body);
    let preview_ics = get(
        router,
        &format!("/status-page/{status_page_id}/maintenance.ics"),
        &own,
    )
    .await?;
    assert_eq!(preview_ics.status, 200, "{}", preview_ics.body);
    let preview_llms = get(
        router,
        &format!("/status-page/{status_page_id}/llms.txt"),
        &own,
    )
    .await?;
    assert_eq!(preview_llms.status, 200, "{}", preview_llms.body);

    // The MCP server's public status page tool reads that page through the page's own route,
    // without credentials, and answers what the route serves.
    let overview = post_json(
        router,
        "/mcp",
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": "get_public_status_page_overview",
            "arguments": {"statusPageIdOrDomain": sp_host},
        }}),
        &[("accept", "application/json")],
    )
    .await?;
    assert_eq!(overview.status, 200, "{}", overview.body);
    let overview = overview.json()?;
    let content = &overview["result"]["structuredContent"];
    assert_eq!(content["success"], true, "{overview}");
    assert_eq!(content["operation"], "get_overview", "{overview}");
    let route = post_json(
        router,
        &format!("/api/status-page/overview/{status_page_id}"),
        &json!({}),
        &[],
    )
    .await?;
    assert_eq!(route.status, 200, "{}", route.body);
    assert_eq!(
        content["data"]["statusPage"],
        route.json()?["statusPage"],
        "{overview}"
    );
    assert_eq!(
        content["data"]["statusPage"]["_id"],
        json!(status_page_id),
        "{overview}"
    );

    // 5. OTLP, MCP, Workflow, Runbook, Notification, and in-process Identity rate limits.
    let unknown_tok = [("x-oneuptime-token", "no-such-key")];
    assert_eq!(
        post_json(
            router,
            "/otlp/v1/logs",
            &json!({"resourceLogs": []}),
            &unknown_tok
        )
        .await?
        .status,
        401
    );
    assert_eq!(get(router, "/mcp/health", &own).await?.status, 200);
    assert_eq!(
        get(router, "/workflow/model-schema/Incident", &own)
            .await?
            .status,
        200
    );
    assert_eq!(
        post_json(
            router,
            "/runbook/run/00000000-0000-0000-0000-000000000001",
            &json!({}),
            &own
        )
        .await?
        .status,
        401
    );
    assert_eq!(
        post_json(
            router,
            "/api/notification/whatsapp/webhook",
            &json!({}),
            &own
        )
        .await?
        .status,
        400
    );

    // In-process LocalCacheBackend enforces Identity rate limits without Valkey, on a server
    // whose email is set up.
    set_up_server_email(&pool).await?;
    let reset = json!({ "data": { "email": "single-node-reset@example.com" } });
    let first = post_json(router, "/api/identity/forgot-password", &reset, &own).await?;
    assert_eq!(first.status, 200, "{}", first.body);
    let second = post_json(router, "/api/identity/forgot-password", &reset, &own).await?;
    assert_eq!(second.status, 429, "{}", second.body);
    // A body larger than the route takes is refused before any route sees it.
    let too_large = send(
        router,
        request(
            Method::POST,
            "/api/identity/forgot-password",
            &[
                ("content-type", "application/json"),
                ("content-length", "1000000000000"),
            ],
        )?,
    )
    .await?;
    assert_eq!(too_large.status, 413, "{}", too_large.body);

    // `/metrics` exposes both runtime Prometheus metrics and telemetry WAL metrics (#14434).
    let metrics = get(router, "/metrics", &own).await?;
    assert_eq!(metrics.status, 200, "{}", metrics.body);
    assert!(
        metrics.body.contains("oneuptime_telemetry_wal_"),
        "expected WAL metrics on /metrics: {}",
        metrics.body
    );

    // Each request is counted once in the HTTP metrics of the Monitor OneUptime page, under
    // the route the mounted routers matched, never as unmatched (#14608); the refused body
    // under no route, as Node counted it ahead of its body limits.
    let counted = |route: &str, code: &str, class: &str| {
        ou_runtime::app_metrics::http::SERVER_REQUEST_COUNT.sum_of(&[
            ("http.request.method", "POST"),
            ("http.route", route),
            ("http.response.status_code", code),
            ("status_class", class),
        ])
    };
    assert_eq!(counted("/api/identity/forgot-password", "200", "2xx"), 1.0);
    assert_eq!(counted("/api/identity/forgot-password", "429", "4xx"), 1.0);
    let unmatched = ou_runtime::app_metrics::http::UNMATCHED_ROUTE;
    assert_eq!(counted(unmatched, "200", "2xx"), 0.0);
    assert_eq!(counted(unmatched, "413", "4xx"), 1.0);
    assert!(
        metrics.body.contains(
            "http_server_request_count_total{http_request_method=\"POST\",\
             http_response_status_code=\"200\",http_route=\"/api/identity/forgot-password\",\
             status_class=\"2xx\"} 1\n"
        ),
        "expected the HTTP metrics on /metrics: {}",
        metrics.body
    );

    Ok(())
}

/// Role-split worker deployments (`AppRole::Worker` and `AppRole::CriticalWorker`) do not mount
/// `BaseApi` or `Identity`, yet must populate all 9 `OnceLock` AI startup backends and all 6
/// `AppDatabase` model-hook relays before workers start (`A5-T8-01`).
#[test]
fn role_split_worker_and_critical_worker_wire_all_ai_backends_and_database_relays() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let files = image()?;
        let files_root = files.path().to_string_lossy().to_string();

        for role in ["worker", "critical-worker"] {
            let env = services.env(&[
                ("APP_ROLE", role),
                ("ONEUPTIME_FILES_ROOT", files_root.as_str()),
                ("ONEUPTIME_SECRET", CLUSTER),
                ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
                ("REGISTER_PROBE_KEY", PROBE_KEY),
            ]);
            let cfg = config(&env)?;
            assert!(
                !cfg.enabled_features
                    .contains(&ou_config::FeatureSet::BaseApi),
                "role={role} must not enable BaseApi"
            );
            assert!(
                !cfg.enabled_features
                    .contains(&ou_config::FeatureSet::Identity),
                "role={role} must not enable Identity"
            );

            let datastores = ou_app::Datastores::connect(&env, LIMIT).await?;
            let database = ou_app::database::AppDatabase::new(&env, &datastores)?;
            let edition = ou_app::edition::decide(&env, None)?;
            let comp = ou_app::features::Composition {
                config: cfg,
                env,
                env_names: Vec::new(),
                files: AppFiles {
                    root: files.path().to_path_buf(),
                },
                datastores,
                database,
                edition,
                gate: ou_runtime::StartupGate::new("OneUptime", "starting"),
                started: ou_app::features::Started::default(),
                migrations: None,
            };

            let (_router, _mounts) = comp.mount().await?;

            // All 9 process-wide AI startup OnceLock backends must be installed.
            assert!(
                ou_ai::incidents_tool_reads::installed_incidents_tool_reader().is_some(),
                "role={role}: incidents_tool_reader not installed"
            );
            assert!(
                ou_ai::cloud_live_read::installed_cloud_live_reader().is_some(),
                "role={role}: cloud_live_reader not installed"
            );
            assert!(
                ou_ai::change_code::installed_code_host_commits().is_some(),
                "role={role}: code_host_commits not installed"
            );
            assert!(
                ou_ai::code_reads::installed_repository_readers().is_some(),
                "role={role}: repository_readers not installed"
            );
            assert!(
                ou_ai::remediation::is_record_feeds_installed(),
                "role={role}: record_feeds not installed"
            );
            assert!(
                ou_ai::docs_tool_reads::installed_docs_tool_reader().is_some(),
                "role={role}: docs_tool_reader not installed"
            );
            assert!(
                ou_ai::toolbox::installed_code_write_backend().is_some(),
                "role={role}: code_write_backend not installed"
            );
            assert!(
                ou_ai::toolbox::installed_data_store_response_backend().is_some(),
                "role={role}: data_store_response_backend not installed"
            );
            assert!(
                ou_ai::toolbox::installed_data_security_proposal_backend().is_some(),
                "role={role}: data_security_proposal_backend not installed"
            );

            // All 6 AppDatabase model-hook relays must be populated on THIS composition's database.
            let relays = comp.database.model_hook_relay_status();
            assert!(
                relays.form_follow_up_state_changes,
                "role={role}: form_follow_up_state_changes relay not filled"
            );
            assert!(
                relays.status_page_subscriber_messages,
                "role={role}: status_page_subscriber_messages relay not filled"
            );
            assert!(
                relays.schedule_change_teller,
                "role={role}: schedule_change_teller relay not filled"
            );
            assert!(
                relays.private_user_invitations,
                "role={role}: private_user_invitations relay not filled"
            );
            assert!(
                relays.keypad_answers,
                "role={role}: keypad_answers relay not filled"
            );
            assert!(
                relays.call_transcripts,
                "role={role}: call_transcripts relay not filled"
            );

            comp.gate.begin_shutdown();
            let _ = comp.drain_background_tasks(Duration::from_secs(5)).await;
        }
        Ok(())
    })
}

/// `GET /status/health` must reflect `Fix` findings from health sources attached in `admin()`
/// (such as `server_setup_source` reporting a failing paging email channel) rather than
/// snapshotting an empty `StatusHealthReader` before sources are attached (`A5-T1-05`).
#[test]
fn status_health_reflects_health_sources_attached_in_admin() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let updated = sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "emailServerType" = 'Sendgrid',
                   "sendgridApiKey" = 'SG.test-key',
                   "sendgridFromEmail" = 'alerts@example.com',
                   "sendgridFromName" = 'OneUptime',
                   "serverSendingHealth" = $1
               WHERE "deletedAt" IS NULL"#,
        )
        .bind(json!({
            "email": {
                "failingSince": "2026-10-01T00:00:00.000Z",
                "lastError": "SMTP connection refused"
            }
        }))
        .execute(&pool)
        .await?;
        if updated.rows_affected() == 0 {
            sqlx::query(
                r#"INSERT INTO "GlobalConfig" (
                       "_id", "version", "emailServerType", "sendgridApiKey",
                       "sendgridFromEmail", "sendgridFromName", "serverSendingHealth"
                   ) VALUES ($1, 1, 'Sendgrid', 'SG.test-key', 'alerts@example.com', 'OneUptime', $2)"#,
            )
            .bind(uuid::Uuid::new_v4())
            .bind(json!({
                "email": {
                    "failingSince": "2026-10-01T00:00:00.000Z",
                    "lastError": "SMTP connection refused"
                }
            }))
            .execute(&pool)
            .await?;
        }

        let files = image()?;
        let env = services.env(&[
            ("ONEUPTIME_SECRET", CLUSTER),
            ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
            ("REGISTER_PROBE_KEY", PROBE_KEY),
        ]);
        let host = env.get("HOST").unwrap_or("localhost");
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;

        let found = fixes_found(&server.router, host).await?;
        assert!(
            found.iter().any(|id| id == "setup-email"),
            "expected setup-email Fix finding from server_setup_source, got {found:?}"
        );

        let health = get(&server.router, "/status/health", &[("host", host)]).await?;
        assert_eq!(
            health.status, 503,
            "GET /status/health must be degraded (503) when server_setup_source reports setup-email Fix: {}",
            health.body
        );
        assert_eq!(health.json()?, json!({"status": "degraded"}));
        let _ = server
            .routes
            .drain_background_tasks(Duration::from_secs(5))
            .await;
        Ok(())
    })
}
