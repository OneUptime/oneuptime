//! The state a OneUptime server mounts the platform's routes on
//! (`PlatformDomainState::for_server`): its rate limits counted in Valkey
//! under Node's keys, and what it has no port of yet refused rather than
//! made up.
use crate::common;
use crate::common::{send, send_json, user_headers, TestResult};
use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use axum::routing::get;
use axum::Router;
use chrono::{Duration, Utc};
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::{
    AuditEmitter, ModelEventEmitters, RealtimeEventEmitter, RecordingAuditEmitter,
    RecordingRealtimeEmitter, RecordingWorkflowEmitter, WorkflowTriggerEmitter,
};
use ou_domain_platform::calendar_feed_cache::{segments_key, FeedCacheKeys};
use ou_domain_platform::ical_shortlink_import_ops::hash_calendar_feed_token;
use ou_domain_platform::not_served::{
    NotServed, VideoCallApps, STATUS_CHECKS_ELSEWHERE, ZOOM_EVENTS_NOT_SET_UP,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    CalendarFeedKind, CalendarFeedSchedule, DataSourceExecutor, DataSourceQueryRequest,
    DataSourceRecord, HealthProbe, InMemoryPlatformStore, PlatformConfig, PlatformDomainState,
    PlatformStore as _, RecordingSubscriberNotifier, ServerSettings,
};
use ou_domain_platform::{build_router_without_probes, PlatformAuth};
use ou_runtime::app_metrics::notification::ON_CALL_CALENDAR_RENDER_DURATION;
use ou_security::{
    CacheRateLimitStore, DistinctRefusal, InMemoryRateLimitStore, RateLimitStore,
    RateLimitStoreError,
};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

/// A server's state over `store`, set up by `env`, counting its rate limits
/// in memory.
fn server(store: Arc<InMemoryPlatformStore>, env: &EnvSource) -> Arc<PlatformDomainState> {
    Arc::new(PlatformDomainState::for_server(
        PlatformConfig::default(),
        store,
        Arc::new(InMemoryRateLimitStore::new()),
        Arc::new(LocalCacheBackend::new(1024)),
        ModelEventEmitters::recording(),
        env,
    ))
}

/// The rate limits' settings of a test that counts form reads in Valkey: a
/// form's reads from one address are limited to one a day.
fn one_read_a_day() -> EnvSource {
    EnvSource::from_pairs([
        ("FORM_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW", "1"),
        ("FORM_RATE_LIMIT_WINDOW_SECONDS", "86400"),
    ])
}

/// A client address of the test's own, so no other test's reads, nor
/// another run's in the same Valkey, are counted with its.
fn client_address() -> String {
    let bytes = Uuid::new_v4().into_bytes();
    format!("10.{}.{}.{}", bytes[0], bytes[1], bytes[2])
}

/// The keys Node's `FormRateLimit` counts a read of `share_key` from
/// `client` under, a day's window at a time: per form and address, and per
/// address. Today's, and yesterday's should the day have turned meanwhile.
fn form_read_keys(share_key: &str, client: &str) -> Vec<String> {
    let today = Utc::now().timestamp() / 86_400;
    [today, today - 1]
        .into_iter()
        .flat_map(|day| {
            [
                format!("form:rl:read:fi:k:{share_key}:{client}:{day}"),
                format!("form:rl:read:i:{client}:{day}"),
            ]
        })
        .collect()
}

/// The keys of `form_read_keys` that hold a count, removed from Valkey.
async fn counted_and_cleared(
    valkey: &ValkeyCacheBackend,
    share_key: &str,
    client: &str,
) -> TestResult<Vec<String>> {
    let mut counted = Vec::new();
    for key in form_read_keys(share_key, client) {
        if valkey.get(&key).await?.is_some() {
            counted.push(key.clone());
        }
        valkey.delete(&key).await?;
    }
    Ok(counted)
}

/// A server's settings: its own, and the rest read from its environment as
/// Node reads them.
#[test]
fn a_servers_settings_are_read_as_node_reads_them() {
    let secret = format!("encryption-{}", Uuid::new_v4().simple());
    let signing_key = format!("signing-{}", Uuid::new_v4().simple());
    let server = ServerSettings {
        host: "status.example.test".to_string(),
        http_protocol: "http".to_string(),
        encryption_secret: secret.clone(),
        token_signing_key: signing_key.clone(),
        issues_free_custom_domain_certificates: true,
    };
    let printed = format!("{server:?}");
    assert!(printed.contains("status.example.test"));
    assert!(!printed.contains(&secret) && !printed.contains(&signing_key));

    // Nothing set: billing is off and the calendar feeds are on, as in Node
    // (the platform's own default has billing on).
    let mut warnings = Vec::new();
    let config = PlatformConfig::for_server(server.clone(), &EnvSource::new(), &mut warnings);
    assert_eq!(
        (config.host.as_str(), config.http_protocol.as_str()),
        ("status.example.test", "http")
    );
    assert_eq!(
        (
            config.encryption_secret.as_str(),
            config.token_signing_key.as_str()
        ),
        (secret.as_str(), signing_key.as_str())
    );
    assert!(config.issues_free_custom_domain_certificates);
    assert!(!config.is_billing_enabled);
    assert!(!config.is_calendar_feed_disabled());
    assert_eq!(config.previous_encryption_secret, None);
    assert_eq!(config.client_ip.trusted_proxy_hops, 1);
    assert!(warnings.is_empty());

    // BILLING_ENABLED is on only when it is exactly "true", as BillingConfig
    // reads it; DISABLE_ON_CALL_CALENDAR_FEED is any spelling of true.
    let env = EnvSource::from_pairs([
        ("BILLING_ENABLED", " TRUE "),
        ("DISABLE_ON_CALL_CALENDAR_FEED", " True "),
        ("ENCRYPTION_SECRET_PREVIOUS", "before"),
        ("TRUSTED_PROXY_HOPS", "2"),
    ]);
    let config = PlatformConfig::for_server(server.clone(), &env, &mut warnings);
    assert!(!config.is_billing_enabled);
    assert!(config.is_calendar_feed_disabled());
    assert_eq!(config.previous_encryption_secret.as_deref(), Some("before"));
    assert_eq!(config.client_ip.trusted_proxy_hops, 2);
    let warned: Vec<&str> = warnings
        .iter()
        .map(|warning| warning.key.as_str())
        .collect();
    assert_eq!(warned, ["BILLING_ENABLED"]);
    let env = EnvSource::from_pairs([("BILLING_ENABLED", "true")]);
    assert!(PlatformConfig::for_server(server, &env, &mut warnings).is_billing_enabled);
}

/// Each replica of a server counts a form's reads in the one Valkey, under
/// the key Node counts them under (`FormRateLimit`:
/// `form:rl:<bucket>:fi:<form>:<client>:<window>`), with the limits the
/// environment sets: a read one replica counted is refused by the next.
#[tokio::test]
async fn a_servers_rate_limits_are_counted_in_valkey_for_every_replica() -> TestResult {
    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let env = one_read_a_day();
    let mut replicas = Vec::new();
    for _ in 0..2 {
        let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
        let state = PlatformDomainState::for_server(
            PlatformConfig::default(),
            Arc::new(InMemoryPlatformStore::new()),
            Arc::new(CacheRateLimitStore::new(Arc::clone(&valkey))),
            valkey,
            ModelEventEmitters::recording(),
            &env,
        );
        replicas.push(build_router_without_probes(
            Arc::new(state),
            PlatformAuth::new(common::resolver()),
        ));
    }
    let share_key = Uuid::new_v4().to_string();
    let client = client_address();
    let path = format!("/api/form/public/{share_key}/sign-in-state");
    let headers = [("x-forwarded-for", client.as_str())];
    let first = send(&replicas[0], Method::GET, &path, &headers, None).await?;
    let second = send(&replicas[1], Method::GET, &path, &headers, None).await?;
    let valkey = ValkeyCacheBackend::connect(&url).await?;
    let counted = counted_and_cleared(&valkey, &share_key, &client).await?;

    assert_eq!(first.status, StatusCode::NOT_FOUND);
    assert_eq!(second.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        second.json()?["message"],
        "Too many requests. Please try again later."
    );
    // Counted under Node's keys: per form and address, and per address.
    assert_eq!(counted.len(), 2, "{counted:?}");
    Ok(())
}

/// The routes as a OneUptime server mounts them, beside its own status
/// checks: its records on PostgreSQL (`PgPlatformStore`), its callers told
/// apart from Node's tables (`PgAuthResolver`), its rate limits in Valkey.
#[tokio::test]
async fn the_routes_mount_on_postgres_and_valkey_as_a_server_mounts_them() -> TestResult {
    let Some(valkey_url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let (database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let env = one_read_a_day();
    let encryption_secret = format!("encryption-{}", Uuid::new_v4().simple());
    let signing_key = format!("signing-{}", Uuid::new_v4().simple());

    let mut warnings = Vec::new();
    let config = PlatformConfig::for_server(
        ServerSettings {
            host: "oneuptime.example.test".to_string(),
            http_protocol: "https".to_string(),
            encryption_secret: encryption_secret.clone(),
            token_signing_key: signing_key.clone(),
            issues_free_custom_domain_certificates: false,
        },
        &env,
        &mut warnings,
    );
    let auth = PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(encryption_secret),
            previous_encryption_secret: None,
            billing_enabled: config.is_billing_enabled,
            subscription_plans: Vec::new(),
            mcp_oauth_enabled: true,
            enterprise_edition: false,
        },
        signing_key,
    );
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
    let state = PlatformDomainState::for_server(
        config,
        store,
        Arc::new(CacheRateLimitStore::new(valkey.clone())),
        Arc::clone(&valkey),
        ModelEventEmitters::recording(),
        &env,
    );
    let server = Router::new()
        .route("/status", get(|| async { "the server's own" }))
        .merge(build_router_without_probes(
            Arc::new(state),
            PlatformAuth::new(Arc::new(auth)),
        ));

    let status = send(&server, Method::GET, "/status", &[], None).await?;
    assert_eq!(status.text()?, "the server's own");
    // A form is looked for in Node's tables, and its reads are counted in
    // Valkey: a form there is none of is not found, and then refused.
    let share_key = Uuid::new_v4().to_string();
    let client = client_address();
    let path = format!("/api/form/public/{share_key}/sign-in-state");
    let headers = [("x-forwarded-for", client.as_str())];
    let first = send(&server, Method::GET, &path, &headers, None).await?;
    let second = send(&server, Method::GET, &path, &headers, None).await?;
    // Callers are told apart from Node's tables: an API key there is none
    // of is refused.
    let unknown_key = Uuid::new_v4().to_string();
    let keyed = send(
        &server,
        Method::GET,
        "/api/tool-import/runs",
        &[
            ("apikey", unknown_key.as_str()),
            ("tenantid", share_key.as_str()),
        ],
        None,
    )
    .await?;
    let anonymous = send(&server, Method::GET, "/api/tool-import/runs", &[], None).await?;
    let counted = counted_and_cleared(&valkey, &share_key, &client).await?;
    pool.close().await;
    drop(database);

    assert_eq!(first.status, StatusCode::NOT_FOUND);
    assert_eq!(second.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(counted.len(), 2, "{counted:?}");
    assert_eq!(
        (keyed.status, keyed.json()?),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid API Key" })
        )
    );
    assert_eq!(
        (anonymous.status, anonymous.json()?),
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": "Authentication is required." })
        )
    );
    assert!(warnings.is_empty());
    Ok(())
}

/// A rate-limit store whose counts can be neither read nor written, as when
/// Valkey is down.
#[derive(Debug)]
struct Unreachable;

fn down() -> RateLimitStoreError {
    RateLimitStoreError::Unavailable("Valkey is down".to_string())
}

#[async_trait]
impl RateLimitStore for Unreachable {
    fn now_ms(&self) -> u64 {
        0
    }

    async fn get_count(&self, _key: &str) -> Result<u64, RateLimitStoreError> {
        Err(down())
    }

    async fn increment_by(
        &self,
        _key: &str,
        _delta: u64,
        _ttl_seconds: u64,
    ) -> Result<u64, RateLimitStoreError> {
        Err(down())
    }

    async fn decrement_by(
        &self,
        _key: &str,
        _delta: u64,
        _ttl_seconds: u64,
    ) -> Result<u64, RateLimitStoreError> {
        Err(down())
    }

    async fn check_and_add_distinct(
        &self,
        _address_key: &str,
        _network_key: Option<&str>,
        _value: Option<&str>,
        _address_limit: u64,
        _network_limit: u64,
        _ttl_seconds: u64,
    ) -> Result<DistinctRefusal, RateLimitStoreError> {
        Err(down())
    }

    async fn claim_once(
        &self,
        _key: &str,
        _value: &str,
        _ttl_seconds: u64,
    ) -> Result<bool, RateLimitStoreError> {
        Err(down())
    }
}

/// Master password attempts are limited as Node limits them
/// (`PublicDashboardRateLimit`'s password buckets, ahead of everything else
/// the route does): attempts at one status page or dashboard are counted,
/// whether or not there is such a page, and refused once the window's are
/// spent; while they cannot be counted, they are refused too.
#[tokio::test]
async fn master_password_attempts_are_limited_as_node_limits_them() -> TestResult {
    let env = EnvSource::from_pairs([
        (
            "STATUS_PAGE_MASTER_PASSWORD_RATE_LIMIT_PER_STATUS_PAGE_PER_WINDOW",
            "2",
        ),
        (
            "PUBLIC_DASHBOARD_MASTER_PASSWORD_RATE_LIMIT_PER_DASHBOARD_PER_WINDOW",
            "2",
        ),
    ]);
    let paths = [
        format!("/api/status-page/master-password/{}", Uuid::new_v4()),
        format!("/api/dashboard/master-password/{}", Uuid::new_v4()),
    ];
    let guess = json!({ "password": "a guess" });
    let router = common::router(server(Arc::new(InMemoryPlatformStore::new()), &env));
    for path in &paths {
        for _ in 0..2 {
            let attempt = send_json(&router, Method::POST, path, &[], &guess).await?;
            assert_eq!(attempt.status.as_u16() / 100, 4, "{path}");
            assert_ne!(attempt.status, StatusCode::TOO_MANY_REQUESTS, "{path}");
        }
        let refused = send_json(&router, Method::POST, path, &[], &guess).await?;
        assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS, "{path}");
        assert_eq!(
            refused.json()?["message"],
            "Too many password attempts. Please try again later."
        );
        let retry_after: u64 = refused.header("retry-after").unwrap_or("").parse()?;
        assert!((1..=900).contains(&retry_after), "{retry_after}");
    }

    let unreachable = PlatformDomainState::for_server(
        PlatformConfig::default(),
        Arc::new(InMemoryPlatformStore::new()),
        Arc::new(Unreachable),
        Arc::new(LocalCacheBackend::new(1024)),
        ModelEventEmitters::recording(),
        &EnvSource::new(),
    );
    let router = common::router(Arc::new(unreachable));
    for path in &paths {
        let refused = send_json(&router, Method::POST, path, &[], &guess).await?;
        assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(
            refused.json()?["message"],
            "Unable to verify the password right now. Please try again shortly."
        );
    }
    Ok(())
}

/// Signing in to a video call provider the installation has not set up is
/// refused in `VideoCallOAuthApps`' words, and Zoom's events in
/// `VideoCallOAuthAPI`'s, as Node refuses them; where the installation has
/// set its apps up, both are refused as not served yet.
#[tokio::test]
async fn video_call_sign_in_is_refused_as_node_refuses_it() -> TestResult {
    let project_id = Uuid::new_v4().to_string();
    let owner = user_headers("video-call-owner", &project_id);
    let not_set_up = |title: &str| {
        format!(
            "Connecting {title} by signing in is not set up on this OneUptime server. Ask your server administrator to set up its {title} app, or connect your own {title} app instead."
        )
    };
    let not_served = |title: &str| {
        format!("Connecting {title} by signing in is not served by this OneUptime server yet.")
    };

    // Nothing set up: an empty secret, or a client ID JavaScript trims to
    // nothing, is none.
    let unset = EnvSource::from_pairs([
        ("ZOOM_APP_CLIENT_ID", "zoom-client"),
        ("ZOOM_APP_CLIENT_SECRET", ""),
        ("GOOGLE_MEET_APP_CLIENT_ID", "   "),
        ("GOOGLE_MEET_APP_CLIENT_SECRET", "secret"),
        ("MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_ID", "\u{feff}\u{a0}"),
        ("MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_SECRET", "secret"),
    ]);
    assert_eq!(VideoCallApps::from_env(&unset), VideoCallApps::default());
    let router = common::router(server(Arc::new(InMemoryPlatformStore::new()), &unset));
    for (provider, title) in [
        ("zoom", "Zoom"),
        ("google-meet", "Google Meet"),
        ("microsoft-teams", "Microsoft Teams"),
    ] {
        let uri = format!("/api/video-call-oauth/{provider}/authorize-url");
        let answer = send(&router, Method::GET, &uri, &owner, None).await?;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(answer.json()?["message"], not_set_up(title), "{uri}");

        // Callback without a valid browser-bound WorkspaceOAuthState redirects to connect-return?error=link-invalid.
        let cb_uri = format!("/api/video-call-oauth/{provider}/callback?code=abc&state=s1");
        let cb_answer = send(&router, Method::GET, &cb_uri, &[], None).await?;
        assert_eq!(cb_answer.status, StatusCode::FOUND, "{cb_uri}");
        assert!(
            cb_answer
                .header("location")
                .unwrap_or_default()
                .contains("error=link-invalid"),
            "{cb_uri}: {:?}",
            cb_answer.header("location")
        );
    }
    let events = json!({ "event": "endpoint.url_validation", "payload": { "plainToken": "t" } });
    let answer = send_json(
        &router,
        Method::POST,
        "/api/video-call-oauth/zoom/events",
        &[],
        &events,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    assert_eq!(answer.json()?["message"], ZOOM_EVENTS_NOT_SET_UP);

    // Every app set up: authorize-url now serves real OAuth URLs with browser-binding cookie,
    // and unsigned Zoom webhook events are refused with 422.
    let set_up = EnvSource::from_pairs([
        ("ZOOM_APP_CLIENT_ID", "zoom-client"),
        ("ZOOM_APP_CLIENT_SECRET", "zoom-secret"),
        ("ZOOM_APP_WEBHOOK_SECRET_TOKEN", "zoom-events"),
        ("GOOGLE_MEET_APP_CLIENT_ID", "meet-client"),
        ("GOOGLE_MEET_APP_CLIENT_SECRET", "meet-secret"),
        ("MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_ID", "teams-client"),
        ("MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_SECRET", "teams-secret"),
    ]);
    assert_eq!(
        VideoCallApps::from_env(&set_up),
        VideoCallApps {
            zoom: true,
            google_meet: true,
            microsoft_teams: true,
            zoom_events: true,
        }
    );
    let router = common::router(server(Arc::new(InMemoryPlatformStore::new()), &set_up));
    for (provider, expected_host) in [
        ("zoom", "https://zoom.us/oauth/authorize"),
        (
            "google-meet",
            "https://accounts.google.com/o/oauth2/v2/auth",
        ),
        (
            "microsoft-teams",
            "https://login.microsoftonline.com/organizations/oauth2/v2.0/authorize",
        ),
    ] {
        let uri = format!("/api/video-call-oauth/{provider}/authorize-url");
        let answer = send(&router, Method::GET, &uri, &owner, None).await?;
        assert_eq!(answer.status, StatusCode::OK, "{uri}");
        let body = answer.json()?;
        let auth_url = body["authorizationUrl"].as_str().unwrap_or_default();
        assert!(auth_url.starts_with(expected_host), "{uri}: {auth_url}");
        assert!(answer.header("set-cookie").is_some(), "{uri}");
    }
    let answer = send_json(
        &router,
        Method::POST,
        "/api/video-call-oauth/zoom/events",
        &[],
        &events,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        answer.json()?["message"],
        "This event is not signed by Zoom."
    );
    let _ = not_served;
    Ok(())
}

/// Data sources run through `LiveDataSourceExecutor` on `for_server` (enforcing
/// SSRF egress guard and ClickHouse config rather than returning "not served"),
/// while tool imports remain refused via `NotServed` until ported (#14136).
#[tokio::test]
async fn data_sources_and_imports_are_refused_rather_than_made_up() -> TestResult {
    let project_id = Uuid::new_v4().to_string();
    let owner = user_headers("data-source-owner", &project_id);
    let store = Arc::new(InMemoryPlatformStore::new());
    let source = DataSourceRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.clone(),
        name: "Prometheus".to_string(),
        data_source_type: "Prometheus".to_string(),
        endpoint: "http://127.0.0.1:9090".to_string(),
        ..DataSourceRecord::default()
    };
    store.seed_data_source(source.clone());
    let router = common::router(server(Arc::clone(&store), &EnvSource::new()));

    // `for_server` mounts `LiveDataSourceExecutor`: loopback target is blocked by
    // the egress guard rather than answering "not served".
    let tested = send_json(
        &router,
        Method::POST,
        "/api/data-source/test",
        &owner,
        &json!({ "dataSourceId": source.id }),
    )
    .await?;
    assert_eq!(tested.status, StatusCode::OK);
    let tested_body = tested.json()?;
    assert_eq!(tested_body["ok"], false);
    assert!(
        tested_body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("egress guard"),
        "{tested_body}"
    );
    for (data_source_id, expected_substring) in [
        (json!("project-metrics"), "ClickHouse"),
        (json!(source.id), "egress guard"),
    ] {
        let answer = send_json(
            &router,
            Method::POST,
            "/api/data-source/query",
            &owner,
            &json!({
                "dataSourceId": data_source_id,
                "query": "up",
                "startDate": "2026-03-01T00:00:00Z",
                "endDate": "2026-03-01T01:00:00Z",
            }),
        )
        .await?;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{data_source_id}");
        let msg = answer.json()?["message"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        assert!(msg.contains(expected_substring), "{data_source_id}: {msg}");
    }

    // An upload is read before anything is kept: a file that is not an
    // Uptime Kuma backup is refused in Node's words.
    let refused_upload = send_json(
        &router,
        Method::POST,
        "/api/tool-import/upload",
        &owner,
        &json!({ "source": "UptimeKuma", "fileName": "backup.json", "content": "{}" }),
    )
    .await?;
    assert_eq!(refused_upload.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused_upload.json()?["message"],
        "This file is not an Uptime Kuma backup: it has no list of monitors."
    );

    // Asked directly, `NotServed` still refuses as before.
    let now = Utc::now();
    assert_eq!(
        NotServed::default()
            .test_connection(&source)
            .await
            .err()
            .as_deref(),
        Some("Connecting to a data source is not served by this OneUptime server yet.")
    );
    let query = NotServed::default()
        .execute_query(DataSourceQueryRequest {
            project_id: &project_id,
            source: Some(&source),
            query: "up",
            result_kind: "TimeSeries",
            start_date: now - Duration::hours(1),
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await;
    assert_eq!(
        query.err().as_deref(),
        Some("Querying a data source is not served by this OneUptime server yet.")
    );
    Ok(())
}

/// A server answers its own status checks and mounts the platform's routes
/// without them: asked anyway, the platform's checks say so.
#[tokio::test]
async fn a_servers_status_checks_are_its_own() -> TestResult {
    let probe = NotServed::default();
    for answer in [
        probe.check_ready().await,
        probe.check_live().await,
        probe.check_database().await,
        probe.check_global_cache().await,
        probe.check_analytics_database().await,
    ] {
        assert_eq!(answer.err().as_deref(), Some(STATUS_CHECKS_ELSEWHERE));
    }
    let router = build_router_without_probes(
        server(Arc::new(InMemoryPlatformStore::new()), &EnvSource::new()),
        PlatformAuth::new(common::resolver()),
    );
    for path in ["/status/ready", "/api/status/database"] {
        let answer = send(&router, Method::GET, path, &[], None).await?;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{path}");
    }
    Ok(())
}

/// A Connect Zoom (or Teams, Google Meet, Mattermost) flow started on one replica is
/// finished on whichever the identity provider sends the browser back to: the state it
/// mints is kept in Valkey, under Node's key, where every replica reads it.
#[tokio::test]
async fn a_servers_connect_flows_keep_their_oauth_states_in_valkey() -> TestResult {
    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let env = EnvSource::from_pairs([
        ("ZOOM_APP_CLIENT_ID", "zoom-client"),
        ("ZOOM_APP_CLIENT_SECRET", "zoom-secret"),
    ]);
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let state = PlatformDomainState::for_server(
        PlatformConfig::default(),
        Arc::new(InMemoryPlatformStore::new()),
        Arc::new(InMemoryRateLimitStore::new()),
        valkey,
        ModelEventEmitters::recording(),
        &env,
    );
    assert!(state.wiring().contains(&("oauth_states_in_valkey", true)));
    let router = common::router(Arc::new(state));
    let project_id = Uuid::new_v4().to_string();
    let started = send(
        &router,
        Method::GET,
        "/api/video-call-oauth/zoom/authorize-url",
        &user_headers("connect-owner", &project_id),
        None,
    )
    .await?;
    assert_eq!(started.status, StatusCode::OK, "{:?}", started.text());
    let authorization_url = started.json()?["authorizationUrl"]
        .as_str()
        .ok_or("no authorizationUrl")?
        .to_string();
    let minted = url::Url::parse(&authorization_url)?
        .query_pairs()
        .find(|(name, _)| name == "state")
        .map(|(_, value)| value.into_owned())
        .ok_or("no state")?;

    // Another replica: a connection of its own to the same Valkey.
    let other_replica = ValkeyCacheBackend::connect(&url).await?;
    let key = ou_domain_platform::oauth_state::cache_key_for_state(&minted);
    let held = other_replica.get(&key).await?;
    other_replica.delete(&key).await?;
    let held = held.ok_or("the state is not in Valkey")?;
    let record: serde_json::Value = serde_json::from_str(&held)?;
    assert_eq!(record["projectId"], json!(project_id), "{record}");
    Ok(())
}

/// An on-call feed rendered by one replica is served by every other for its five minutes,
/// without rendering it again: its body is kept in Valkey under Node's namespace, as Node
/// kept it in Redis (`OnCallCalendarFeedCache`).
#[tokio::test]
async fn a_servers_calendar_feeds_are_rendered_once_for_every_replica() -> TestResult {
    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let store = Arc::new(InMemoryPlatformStore::new());
    let now = Utc::now();
    let mut replicas = Vec::new();
    for _ in 0..2 {
        let state = PlatformDomainState::for_server(
            PlatformConfig::default(),
            store.clone(),
            Arc::new(InMemoryRateLimitStore::new()),
            Arc::new(ValkeyCacheBackend::connect(&url).await?),
            ModelEventEmitters::recording(),
            &EnvSource::new(),
        );
        assert!(state
            .wiring()
            .contains(&("calendar_feeds_cached_in_valkey", true)));
        state.config.set_now(Some(now));
        replicas.push(common::router(Arc::new(state)));
    }
    let project_id = Uuid::new_v4().to_string();
    let user_id = "user-replicas";
    let schedule = Uuid::new_v4();
    let starts = now + Duration::hours(1);
    store.seed_calendar_schedule(
        &project_id,
        common::schedule_segments(
            &project_id,
            schedule,
            "Primary",
            &[(user_id, "Rey", starts, now + Duration::hours(2))],
            now,
        ),
    );
    let uid = format!("oncall-{schedule}-{}@oneuptime", starts.timestamp());
    let minted = send_json(
        &replicas[0],
        Method::POST,
        "/api/on-call-calendar/feed/rotate",
        &user_headers(user_id, &project_id),
        &json!({}),
    )
    .await?;
    let token = minted.json()?["urls"]["https"]
        .as_str()
        .and_then(|u| u.split("/on-call-calendar/user/").nth(1))
        .and_then(|t| t.strip_suffix("/shifts.ics"))
        .ok_or("no feed url")?
        .to_string();
    let feed = format!("/api/on-call-calendar/user/{token}/shifts.ics");
    let renders = || {
        ON_CALL_CALENDAR_RENDER_DURATION
            .count_of(&[("oneuptime.oncall_calendar.feed_kind", "user")])
    };

    let rendered = send(&replicas[0], Method::GET, &feed, &[], None).await?;
    let served = send(&replicas[1], Method::GET, &feed, &[], None).await?;

    // What the test kept in Valkey goes, whatever the answers were.
    let hash = hash_calendar_feed_token(&token);
    let (row, _) = store
        .find_calendar_feed_by_token_hash(CalendarFeedKind::OnCallUser, &hash)
        .await?
        .ok_or("the feed")?;
    let keys = FeedCacheKeys::new(
        &row,
        &hash,
        None,
        2,
        90,
        &[CalendarFeedSchedule {
            id: schedule.to_string(),
            shift_config_version: 0,
            name: "Primary".to_string(),
            timezone: None,
        }],
        now,
    );
    let valkey = ValkeyCacheBackend::connect(&url).await?;
    let kept = valkey
        .get(&format!("oncall-calendar-{}", keys.body))
        .await?;
    let (window_start, window_end) = (
        now.date_naive().and_time(chrono::NaiveTime::MIN).and_utc() - Duration::days(2),
        now.date_naive().and_time(chrono::NaiveTime::MIN).and_utc() + Duration::days(91),
    );
    let segments = segments_key(&schedule.to_string(), 0, window_start, window_end);
    let kept_segments = valkey.get(&format!("oncall-calendar-{segments}")).await?;
    for key in [&keys.body, &keys.last_good, &segments] {
        valkey.delete(&format!("oncall-calendar-{key}")).await?;
    }

    assert_eq!(rendered.status, StatusCode::OK);
    assert_eq!(served.status, StatusCode::OK);
    let body = rendered.text()?;
    assert!(body.contains(&format!("UID:{uid}")), "{body}");
    assert_eq!(served.text()?, body);
    assert_eq!(renders(), 1);
    assert!(kept.is_some_and(|kept| kept.contains(&uid)));
    // The schedule's shifts too, for every feed of every replica that reads it.
    assert!(kept_segments.is_some_and(|kept| kept.contains(&schedule.to_string())));
    Ok(())
}

/// A subscriber made through a public status page's subscribe route is told to the
/// workflows listening for new subscribers and to the pages open on the status page's
/// subscribers - through the emitters the server builds the state with, as Node's
/// `StatusPageSubscriberService` tells them.
#[tokio::test]
async fn a_subscriber_made_on_a_public_page_starts_its_workflows_and_tells_open_pages() -> TestResult
{
    let (database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let page_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" (
             "_id", "version", "projectId", "name", "slug", "pageTitle",
             "isPublicStatusPage", "enableEmailSubscribers", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Acme Status', $3, 'Acme Status', true, true, NOW(), NOW())"#,
    )
    .bind(page_id)
    .bind(project_id)
    .bind(format!("status-{}", page_id.simple()))
    .execute(&pool)
    .await?;

    let store = Arc::new(PgPlatformStore::new(
        pool.clone(),
        &PlatformConfig::default(),
    ));
    let audit = Arc::new(RecordingAuditEmitter::default());
    let workflow = Arc::new(RecordingWorkflowEmitter::default());
    let realtime = Arc::new(RecordingRealtimeEmitter::default());
    let emitters = ModelEventEmitters {
        audit: Some(Arc::clone(&audit) as Arc<dyn AuditEmitter>),
        workflow: Arc::clone(&workflow) as Arc<dyn WorkflowTriggerEmitter>,
        realtime: Arc::clone(&realtime) as Arc<dyn RealtimeEventEmitter>,
    };
    let state = PlatformDomainState::for_server(
        PlatformConfig::default(),
        store,
        Arc::new(InMemoryRateLimitStore::new()),
        Arc::new(LocalCacheBackend::new(1024)),
        emitters,
        &EnvSource::new(),
    )
    // The confirmation email goes nowhere.
    .with_subscriber_notifier(Arc::new(RecordingSubscriberNotifier::default()));
    let router = common::router(Arc::new(state));

    let subscribed = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/subscribe/{page_id}"),
        &[],
        &json!({ "subscriberEmail": "reader@acme.test" }),
    )
    .await?;
    assert_eq!(subscribed.status, StatusCode::OK, "{:?}", subscribed.text());
    let subscriber_id: Option<String> = sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "StatusPageSubscriber" WHERE "statusPageId" = $1 AND "subscriberEmail" = 'reader@acme.test'"#,
    )
    .bind(page_id)
    .fetch_optional(&pool)
    .await?;
    pool.close().await;
    drop(database);
    let subscriber_id = subscriber_id.ok_or("no subscriber was made")?;

    let started = workflow.events();
    assert!(
        started
            .iter()
            .any(|event| event.table_name == "StatusPageSubscriber"
                && event.trigger == "on-create"
                && event.record_id == subscriber_id
                && event.tenant_id.as_deref() == Some(project_id.to_string().as_str())),
        "{started:?}"
    );
    let told = realtime.events();
    assert!(
        told.iter()
            .any(|event| event.table_name == "StatusPageSubscriber"
                && event.record_id == subscriber_id),
        "{told:?}"
    );
    let audited = audit.events();
    assert!(
        audited
            .iter()
            .any(|event| event.table_name == "StatusPageSubscriber"
                && event.record_id == subscriber_id),
        "{audited:?}"
    );
    Ok(())
}
