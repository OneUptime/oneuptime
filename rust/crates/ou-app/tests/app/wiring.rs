//! The server as `ou_app::compose` builds it holds the real part of every feature that
//! had a stand-in (#14408): what each state reports it was built with, and what those parts
//! do - a connect flow's state kept in Valkey, a public subscriber starting its workflows
//! and written to the audit log, a probe's heartbeat read back by the Dashboard.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use ou_app::datastores::Datastores;
use ou_app::enterprise::EnterpriseModule;
use ou_app::keys::token_signing_key;
use ou_app::{AppFiles, BootPolicy, ServerInputs};
use ou_auth::crypto_tokens::{JsonWebToken, UserSessionClaims};
use ou_auth::store::{IdentityStore, UserRecord};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_config::AppConfig;
use ou_db_pg::{AuditEmitter, RecordingAuditEmitter};
use ou_domain_platform::oauth_state::cache_key_for_state;
use ou_ingest::probe_heartbeat::{
    ProbeReplicaDiagnosticsStore, PROBE_REPLICA_DIAGNOSTICS_KEY_PREFIX,
};
use ou_runtime::RuntimeState;
use ou_testkit::service_url;
use serde_json::json;
use uuid::Uuid;

use crate::support::{get, identity_store, image, logged, post_json, Services, TestResult, LIMIT};

/// An Enterprise module that keeps an audit log, as the Enterprise Edition's does: the
/// server's states are to write to it.
#[derive(Debug, Default)]
struct AuditLogging {
    audit: Arc<RecordingAuditEmitter>,
}

#[async_trait]
impl EnterpriseModule for AuditLogging {
    fn name(&self) -> &str {
        "audit-logging"
    }

    fn version(&self) -> &str {
        "0.0.1"
    }

    fn audit_log_recorder(&self, _: &Datastores) -> Option<Arc<dyn AuditEmitter>> {
        Some(Arc::clone(&self.audit) as Arc<dyn AuditEmitter>)
    }
}

/// A project, its owner signed in, a probe of the project's and a public status page
/// that takes email subscribers, as Node's tables keep them.
struct Seeded {
    project: String,
    probe: String,
    status_page: String,
    workflow: String,
    cookie: String,
}

async fn seed(pool: &sqlx::PgPool, env: &ou_config::EnvSource) -> TestResult<Seeded> {
    let store = identity_store(pool.clone());
    let owner = Uuid::new_v4().to_string();
    let email = format!("owner-{}@example.com", Uuid::new_v4().simple());
    store
        .upsert_user(UserRecord {
            id: owner.clone(),
            email: email.clone(),
            name: "Owner".into(),
            timezone: None,
            clock_format: None,
            language: None,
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
    let session = store.create_session(&owner, true, None, None).await?.id;
    let claims = UserSessionClaims {
        user_id: owner.clone(),
        email,
        name: "Owner".into(),
        timezone: None,
        is_master_admin: false,
        is_global_login: true,
        session_id: session,
        signed_in_at: None,
        last_active_at: None,
    };
    let key = token_signing_key(pool, env).await?;
    let token = JsonWebToken::sign_user_login_token(&key, &claims, 900, None)?;

    let project = Uuid::new_v4().to_string();
    let team = Uuid::new_v4().to_string();
    let probe = Uuid::new_v4().to_string();
    let status_page = Uuid::new_v4().to_string();
    let workflow = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, 'Wired', $2)"#,
    )
    .bind(&project)
    .bind(format!("wired-{project}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, 'Owners', $3)"#,
    )
    .bind(&team)
    .bind(&project)
    .bind(format!("owners-{team}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2::uuid, $3::uuid, $4::uuid, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(&project)
    .bind(&team)
    .bind(&owner)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission")
           VALUES ($1, 1, $2::uuid, $3::uuid, 'ProjectOwner', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(&project)
    .bind(&team)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "projectId", "name", "slug", "key", "probeVersion",
               "isGlobalProbe", "connectionStatus", "version")
           VALUES ($1::uuid, $2::uuid, 'Office Probe', $3, 'probe-key', '18.8.0', false, 'Connected', 1)"#,
    )
    .bind(&probe)
    .bind(&project)
    .bind(format!("probe-{probe}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "pageTitle",
               "isPublicStatusPage", "enableEmailSubscribers")
           VALUES ($1::uuid, 1, $2::uuid, 'Wired Status', $3, 'Wired Status', true, true)"#,
    )
    .bind(&status_page)
    .bind(&project)
    .bind(format!("status-{status_page}"))
    .execute(pool)
    .await?;
    // A workflow listening for the status page's new subscribers, as the Dashboard saves it.
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled",
               "isArchived", "triggerId")
           VALUES ($1::uuid, 1, $2::uuid, 'New subscriber', $3, true, false, 'status-page-subscriber-on-create')"#,
    )
    .bind(&workflow)
    .bind(&project)
    .bind(format!("workflow-{workflow}"))
    .execute(pool)
    .await?;
    Ok(Seeded {
        project,
        probe,
        status_page,
        workflow,
        cookie: format!("user-token={token}"),
    })
}

/// The server's start-up composition, with the module an Enterprise build hands it: every
/// state reports the real part in place of the stand-in it had, and the parts work.
#[tokio::test]
async fn the_composed_server_holds_the_real_part_of_every_feature() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let Some(valkey_url) = service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    logged();
    let pool = services.db.connect().await?;
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let files = image()?;
    let env = services.env(&[
        ("HOST", "oneuptime.example.com"),
        ("ZOOM_APP_CLIENT_ID", "zoom-client"),
        ("ZOOM_APP_CLIENT_SECRET", "zoom-secret"),
    ]);
    let config = AppConfig::from_env(&env, None, None)?;
    let module = Arc::new(AuditLogging::default());
    let runtime = RuntimeState::new("app", "OneUptime", "1.0.0", "abc");
    runtime.gate().open();
    let server = ou_app::compose(ServerInputs {
        config: &config,
        env: &env,
        env_names: Vec::new(),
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
        clickhouse_tables: Default::default(),
        health_interval: Duration::from_millis(50),
        enterprise: Some(Arc::clone(&module) as Arc<dyn EnterpriseModule>),
        migrations: None,
    })
    .await?;
    let mounts = server
        .routes
        .mounted_within(LIMIT)
        .await
        .ok_or("the routes were not mounted")?;
    let has = |router: &str, part: &str| {
        mounts
            .wiring
            .iter()
            .find(|wired| wired.router.starts_with(router))
            .and_then(|wired| wired.has(part))
    };

    // Each add of a notification method that sends a code is counted before it is made.
    assert_eq!(
        has(
            "ou_base_api::BaseApiRouter",
            "limits_notification_method_adds"
        ),
        Some(true)
    );
    // Each project's Prometheus- and Loki-compatible queries a minute are counted.
    assert_eq!(
        has(
            "ou_analytics_api::analytics_router",
            "limits_compatible_queries"
        ),
        Some(true)
    );
    // What a product keeps in ClickHouse is not changed while a server admin has it off.
    assert_eq!(
        has(
            "ou_analytics_api::analytics_router",
            "refuses_writes_while_a_product_is_off"
        ),
        Some(true)
    );
    // The wrong keys sent for AI agents and Runners on the code-fix routes are counted in the
    // counter every server shares.
    assert_eq!(
        has(
            "ou_ai::build_app_pipelines_router",
            "counts_wrong_agent_keys_together"
        ),
        Some(true)
    );
    // An OAuth 2.0 workflow variable's token is asked of its identity provider, the
    // workflow routes read the server's product switches for each request, so they are
    // refused while Workflows is switched off, and the routes that take the cluster key
    // keep its wrong-key limit.
    for part in [
        "refreshes_oauth_tokens",
        "refuses_while_workflows_off",
        "limits_wrong_cluster_keys",
    ] {
        assert_eq!(
            has("ou_workflow::api::build_router", part),
            Some(true),
            "{part}"
        );
    }
    // The connect flows keep their states where every replica reads them, a
    // subscriber's writes are told to the audit log, the workflows and open pages,
    // a form that is submitted starts its workflow, and a status page is read once
    // for all who open it within some seconds.
    for part in [
        "oauth_states_in_valkey",
        "has_audit_emitter",
        "has_workflow_emitter",
        "has_realtime_emitter",
        "starts_form_workflows",
        "shares_status_page_reads",
    ] {
        assert_eq!(
            has("ou_domain_platform::build_api_router", part),
            Some(true),
            "{part}"
        );
    }
    // A probe's status is read from the hashes its heartbeats write in Valkey, what the
    // removal of a notification method costs its person is asked of On-Call Readiness, as is
    // whether on-call is set up, and why a step of Home's checklist is open of Setup Health.
    for part in [
        "probe_status_in_valkey",
        "asks_readiness_of_removals",
        "reads_setup_findings",
    ] {
        assert_eq!(
            has("ou_domain_core::build_router", part),
            Some(true),
            "{part}"
        );
    }
    // On-call writes its schedules' layers to the audit log, and keeps what it caches
    // where every replica reads it.
    for part in ["cache_in_valkey", "has_audit_emitter"] {
        assert_eq!(
            has("ou_domain_incidents::build_router", part),
            Some(true),
            "{part}"
        );
    }
    // A log level raised in the Admin Dashboard is applied to this server's own logs
    // (through the switch the binary sets its logs up with; this test's are its own) and
    // answered to the runners.
    assert_eq!(
        has(
            "ou_admin::build_admin_router",
            "applies_raises_to_this_process"
        ),
        Some(true)
    );
    assert_eq!(
        has(
            "ou_runbook::server_api::build_router",
            "answers_raised_log_levels"
        ),
        Some(true)
    );
    // A Database Agent is handed its server's databases to read (`data_observability_agent.rs`).
    assert_eq!(
        has(
            "ou_runbook::server_api::build_router",
            "serves_data_observability"
        ),
        Some(true)
    );
    // An AI job's output is stored with what a model is never shown masked too.
    assert_eq!(
        has(
            "ou_runbook::server_api::build_router",
            "redacts_ai_job_text_for_models"
        ),
        Some(true)
    );

    let seeded = seed(&pool, &env).await?;
    let router = &server.router;
    let signed_in = [
        ("host", "oneuptime.example.com"),
        ("cookie", seeded.cookie.as_str()),
        ("tenantid", seeded.project.as_str()),
    ];
    let valkey = ValkeyCacheBackend::connect(&valkey_url).await?;

    // A probe's heartbeat, written as the probe ingest writes it, is what the Dashboard
    // reads of the probe's self-checks. The key's form is Node's: the probe's id is new.
    let diagnostics_key = format!("{PROBE_REPLICA_DIAGNOSTICS_KEY_PREFIX}{}", seeded.probe);
    let cache = ValkeyCacheBackend::connect(&valkey_url).await?;
    let written = ProbeReplicaDiagnosticsStore::new(Arc::new(cache))
        .record(
            &seeded.probe,
            &json!({
                "instanceId": "replica-1",
                "hostname": "probe-a.local",
                "reportedAt": Utc::now().to_rfc3339(),
                "icmpCapable": false,
                "icmpError": "ping is not allowed in this container",
                "devShmFreeBytes": 1_048_576,
            }),
            Utc::now(),
        )
        .await;
    let self_checks = get(
        router,
        &format!("/api/probe/{}/self-checks", seeded.probe),
        &signed_in,
    )
    .await;
    valkey.delete(&diagnostics_key).await?;
    assert!(written, "the heartbeat's diagnostics were not written");
    let self_checks = self_checks?;
    assert_eq!(self_checks.status, 200, "{}", self_checks.body);
    let answer = self_checks.json()?;
    assert_eq!(
        answer["replicas"][0]["icmpCapable"],
        json!(false),
        "{answer}"
    );
    assert_eq!(
        answer["replicas"][0]["icmpError"],
        json!("ping is not allowed in this container")
    );
    assert_eq!(answer["replicas"][0]["devShmFreeBytes"], json!(1_048_576));

    // A Connect Zoom started on this replica keeps its state in Valkey, under Node's key,
    // where the replica the browser comes back to reads it.
    let connect = get(
        router,
        "/api/video-call-oauth/zoom/authorize-url",
        &signed_in,
    )
    .await?;
    let minted = connect
        .json()
        .ok()
        .and_then(|answer| answer["state"].as_str().map(str::to_string));
    let held = match &minted {
        Some(minted) => {
            let key = cache_key_for_state(minted);
            let held = valkey.get(&key).await?;
            valkey.delete(&key).await?;
            held
        }
        None => None,
    };
    assert_eq!(connect.status, 200, "{}", connect.body);
    let held: serde_json::Value =
        serde_json::from_str(&held.ok_or("the connect flow's state is not in Valkey")?)?;
    assert_eq!(held["projectId"], json!(seeded.project), "{held}");

    // A subscriber made on the public status page starts the workflow listening for new
    // subscribers, and is written to the module's audit log.
    let subscribed = post_json(
        router,
        &format!("/api/status-page/subscribe/{}", seeded.status_page),
        &json!({ "subscriberEmail": "reader@example.com" }),
        &[("host", "oneuptime.example.com")],
    )
    .await?;
    assert_eq!(subscribed.status, 200, "{}", subscribed.body);
    let subscriber: String = sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "StatusPageSubscriber" WHERE "statusPageId" = $1::uuid"#,
    )
    .bind(&seeded.status_page)
    .fetch_one(&pool)
    .await?;
    let started = tokio::time::timeout(LIMIT, async {
        loop {
            let runs: Result<i64, sqlx::Error> = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "WorkflowLog" WHERE "workflowId" = $1::uuid"#,
            )
            .bind(&seeded.workflow)
            .fetch_one(&pool)
            .await;
            match runs {
                Ok(0) => tokio::time::sleep(Duration::from_millis(50)).await,
                other => break other,
            }
        }
    })
    .await;
    assert!(
        matches!(started, Ok(Ok(1))),
        "the workflow listening for new subscribers did not start once: {started:?}"
    );
    let audited = module.audit.events();
    assert!(
        audited
            .iter()
            .any(|event| event.table_name == "StatusPageSubscriber"
                && event.operation == "create"
                && event.record_id == subscriber),
        "{audited:?}"
    );
    pool.close().await;
    Ok(())
}
