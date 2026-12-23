//! Live PostgreSQL + Cache regression tests for Audit Round 5 W2 (`ou-domain-core`):
//! covers `A5-T2-01` (admin security alert email), `A5-T2-03`, `A5-T2-04`, `A5-T2-07`,
//! `A5-T2-10` (probe-tie follow-up), `A5-T2-14`, `A5-T2-17`, `A5-T2-19`, `A5-T5-04`,
//! and `A5-T5-12`.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::enterprise_features::{CommunityEditionFeatures, EnterpriseFeatures};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnDelete, PgHookRegistry, PgRow,
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::account_emails::{AccountEmailHooks, EMAIL_ADDRESS_CHANGED_BY_IDENTITY_PROVIDER, EMAIL_ADDRESS_CHANGED_BY_KEY};
use ou_domain_core::cloud_parity::DEFAULT_MQTT_TOPIC_TEMPLATE;
use ou_domain_core::hooks::{
    register_model_hooks_with_deps, CoreHookDeps, MonitorProbeTieFollowUpHooks,
    PublicNoteApproverReconciler, PublicNoteApproverReconcilerRelay,
    UserNotificationRuleAdminEmailHooks,
};
use ou_domain_core::network_parity::register_network_hooks;
use ou_domain_core::{
    build_router, CoreDomainConfig, CoreDomainState, CoreStore, GlobalConfigState, PgCoreStore,
};
use ou_model_hooks::cache_generations::format_cache_key;
use ou_model_hooks::resource_defaults::{
    oncall_project_calendar_cache_key, oncall_schedule_calendar_cache_key,
    oncall_user_calendar_cache_key, ON_DUTY_POLICIES_CACHE_NAMESPACE,
};
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, HookCache, ModelHookDeps,
    ScheduleRosterRefresher, ScheduleRosterRefresherRelay,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_log::EmailLogRow;
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading, ServerEmailSettings,
};
use ou_notifications::email_store::EmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::notification_records::NotificationRecords;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn obj(value: Value) -> TestResult<Map<String, Value>> {
    value
        .as_object()
        .cloned()
        .ok_or_else(|| "expected JSON object".into())
}

fn id_of(record: &Map<String, Value>) -> TestResult<Uuid> {
    let raw = record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id")?;
    Ok(Uuid::parse_str(raw)?)
}

#[derive(Debug)]
struct FakeEmailStore;

#[async_trait]
impl NotificationRecords for FakeEmailStore {
    async fn is_project_blocked(&self, _project_id: &str) -> Result<bool, DbError> {
        Ok(false)
    }

    async fn record_send_result(
        &self,
        _timeline_id: &str,
        _succeeded: bool,
        _status_message: &str,
    ) -> Result<bool, DbError> {
        Ok(true)
    }
}

#[async_trait]
impl EmailStore for FakeEmailStore {
    async fn saved_server_email_settings(&self) -> Result<Option<ServerEmailSettings>, DbError> {
        Ok(Some(ServerEmailSettings {
            smtp_host: Some("smtp.example.com".to_string()),
            smtp_port: Some(587),
            smtp_from_email: Some("noreply@example.com".to_string()),
            smtp_from_name: Some("OneUptime".to_string()),
            ..ServerEmailSettings::default()
        }))
    }

    async fn create_email_log(&self, _row: &EmailLogRow) -> Result<(), DbError> {
        Ok(())
    }

    async fn create_server_email_log(&self, _row: PgRow) -> Result<(), DbError> {
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct CapturingOutbox(Arc<Mutex<Vec<EmailMessage>>>);

#[async_trait]
impl MailTransport for CapturingOutbox {
    fn provider_name(&self) -> &'static str {
        "CapturingOutbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for CapturingOutbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(self.clone()))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(self.clone())
    }
}

fn capturing_mail_service() -> (Arc<MailService>, Arc<Mutex<Vec<EmailMessage>>>) {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let mail = Arc::new(MailService::new(
        Arc::new(FakeEmailStore),
        Arc::new(CapturingOutbox(Arc::clone(&sent))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "http://localhost/admin".to_string(),
    ));
    (mail, sent)
}

#[derive(Debug, Default)]
struct RecordingApproverReconciler {
    projects: Mutex<Vec<Vec<Uuid>>>,
}

#[async_trait]
impl PublicNoteApproverReconciler for RecordingApproverReconciler {
    async fn after_team_members_changed(&self, project_ids: &[Uuid]) {
        self.projects.lock().push(project_ids.to_vec());
    }
}

#[derive(Debug, Default)]
struct RecordingScheduleRefresher {
    calls: Mutex<Vec<(Uuid, Uuid, Vec<Uuid>)>>,
}

#[async_trait]
impl ScheduleRosterRefresher for RecordingScheduleRefresher {
    async fn refresh_schedule(
        &self,
        project_id: Uuid,
        schedule_id: Uuid,
        extra_user_ids: &[Uuid],
    ) {
        self.calls
            .lock()
            .push((project_id, schedule_id, extra_user_ids.to_vec()));
    }
}

#[derive(Debug)]
struct ScimActiveFeatures;

impl EnterpriseFeatures for ScimActiveFeatures {
    fn is_enterprise_edition(&self) -> bool {
        true
    }

    fn is_feature_active(&self, feature: &str) -> bool {
        feature == "scim"
    }
}

struct CountingDeleteHook(Arc<AtomicUsize>);

#[async_trait]
impl ModelHooks for CountingDeleteHook {
    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.0.fetch_add(deleted_ids.len(), Ordering::SeqCst);
        Ok(())
    }
}

fn owner_props(user_id: Uuid, project_id: Uuid) -> InteractionProps {
    let pid = project_id.to_string();
    let uid = user_id.to_string();
    let mut props = InteractionProps::for_user(&uid, Some(&pid));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![pid.clone()],
        global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
    });
    props.user_tenant_access_permission.insert(
        pid,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(format!("A5 Core {}", id.simple()))
    .bind(format!("a5-core-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_user(pool: &PgPool, name: &str, email: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, false, false, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(name)
    .bind(email)
    .bind(format!("user-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_team_and_member(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    accepted: bool,
) -> TestResult<(Uuid, Uuid)> {
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("Team {}", team_id.simple()))
    .bind(format!("team-{}", team_id.simple()))
    .execute(pool)
    .await?;
    let tm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, NOW(), NOW())"#,
    )
    .bind(tm_id)
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .bind(accepted)
    .execute(pool)
    .await?;
    Ok((team_id, tm_id))
}

/// `A5-T2-01` (email half) & `A5-T5-12` (`account_emails.rs` half):
/// - Admin create/update/delete on another user's `UserNotificationRule` sends security-alert
///   email to rule owner (`SimpleMessage.hbs`), while self-edit sends nothing.
/// - Updating `User.email` with `misc_data_props["emailAddressChangedBy"] == "identityProvider"`
///   renders the `changedByIdentityProvider` branch in `EmailAddressChanged.hbs`.
#[tokio::test]
async fn a5_t2_01_admin_rule_email_and_a5_t5_12_scim_email_attribution() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (mail, sent) = capturing_mail_service();
    let mut registry = PgHookRegistry::new();
    let base_deps = ModelHookDeps::new().with_postgres(pool.clone());
    register_base_model_hooks(&mut registry, &base_deps)?;
    registry.register_additional(
        "UserNotificationRule",
        Arc::new(UserNotificationRuleAdminEmailHooks::with_mail_service(
            Arc::clone(&mail),
        )),
    )?;
    registry.register_additional(
        "User",
        Arc::new(AccountEmailHooks::with_mail_service(Arc::clone(&mail))),
    )?;
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );

    let project = seed_project(&pool).await?;
    let admin = seed_user(&pool, "Alice Admin", "alice-admin@example.com").await?;
    let victim = seed_user(&pool, "Bob Victim", "bob-victim@example.com").await?;
    seed_team_and_member(&pool, project, admin, true).await?;
    seed_team_and_member(&pool, project, victim, true).await?;

    let victim_email = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "verificationCode", "isVerified")
           VALUES ($1, 1, $2, $3, 'bob-victim@example.com', '123456', true)"#,
    )
    .bind(victim_email)
    .bind(project)
    .bind(victim)
    .execute(&pool)
    .await?;

    let unr_tbl = find_table("UserNotificationRule").ok_or("UserNotificationRule")?;
    let admin_props = owner_props(admin, project);
    let victim_props = owner_props(victim, project);

    // 1. Victim creating own rule sends NO admin alert email.
    let own = svc
        .create(
            unr_tbl,
            obj(json!({
                "projectId": project,
                "userId": victim,
                "userEmailId": victim_email,
                "ruleType": "When incident is created",
            }))?,
            &victim_props,
            vec![],
        )
        .await?
        .record;
    let own_id = id_of(&own)?;
    assert_eq!(sent.lock().len(), 0);

    // 2. Admin creating rule for victim -> sends "added" alert email to victim.
    let admin_created = svc
        .create(
            unr_tbl,
            obj(json!({
                "projectId": project,
                "userId": victim,
                "userEmailId": victim_email,
                "notifyAfterMinutes": 5,
                "ruleType": "When incident is created",
            }))?,
            &admin_props,
            vec![],
        )
        .await?
        .record;
    let rule_id = id_of(&admin_created)?;
    assert_eq!(sent.lock().len(), 1);
    assert_eq!(sent.lock()[0].to_email, "bob-victim@example.com");
    assert_eq!(
        sent.lock()[0].subject,
        "Your on-call notification rules were added by an administrator"
    );
    assert!(sent.lock()[0].body_html.contains("Alice Admin"));

    // 3. Admin updating victim's rule -> sends "changed" alert email.
    svc.update_by(
        unr_tbl,
        UpdateBy::by_id(
            rule_id,
            obj(json!({ "notifyAfterMinutes": 10 }))?,
            admin_props.clone(),
        ),
    )
    .await?;
    assert_eq!(sent.lock().len(), 2);
    assert_eq!(
        sent.lock()[1].subject,
        "Your on-call notification rules were changed by an administrator"
    );

    // 4. Admin deleting victim's rule -> sends "deleted" alert email with deletion warning.
    svc.delete_by(unr_tbl, DeleteBy::by_id(own_id, admin_props.clone()))
        .await?;
    assert_eq!(sent.lock().len(), 3);
    assert_eq!(
        sent.lock()[2].subject,
        "Your on-call notification rules were deleted by an administrator"
    );
    assert!(sent.lock()[2]
        .body_html
        .contains("you may no longer be notified when you are on call"));

    // 5. A5-T5-12: SCIM email change sets misc_data_props["emailAddressChangedBy"] = "identityProvider"
    //    -> old address receives the identity-provider wording in EmailAddressChanged.hbs!
    sent.lock().clear();
    let user_tbl = find_table("User").ok_or("User")?;
    let mut upd = UpdateBy::by_id(
        victim,
        obj(json!({ "email": "bob-scim-new@example.com" }))?,
        InteractionProps::root(),
    );
    upd.misc_data_props.insert(
        EMAIL_ADDRESS_CHANGED_BY_KEY.to_string(),
        Value::String(EMAIL_ADDRESS_CHANGED_BY_IDENTITY_PROVIDER.to_string()),
    );
    svc.update_by(user_tbl, upd).await?;

    // Wait briefly for AccountEmailHooks spawned tokio task to hand email to outbox.
    for _ in 0..40 {
        if sent
            .lock()
            .iter()
            .any(|m| m.to_email == "bob-victim@example.com")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let old_addr_mail = sent
        .lock()
        .iter()
        .find(|m| m.to_email == "bob-victim@example.com")
        .cloned()
        .ok_or("expected EmailAddressChanged mail to previous email address")?;
    assert!(
        old_addr_mail.body_html.contains("identity provider"),
        "expected identity provider wording in body, got: {}",
        old_addr_mail.body_html
    );
    Ok(())
}

/// `A5-T2-03` (#16810): Deleting a `NetworkAlertPolicy` deletes its owned monitors via IDs
/// captured in `on_before_delete` before FK `ON DELETE SET NULL` can orphan them.
#[tokio::test]
async fn a5_t2_03_network_alert_policy_delete_removes_owned_monitors_before_orphan() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mut registry = PgHookRegistry::new();
    register_network_hooks(&mut registry)?;
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );

    let project = seed_project(&pool).await?;
    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES ($1, 1, $2, 'Operational', 'op-nap', '#22c55e', 1, true)"#,
    )
    .bind(status_id)
    .bind(project)
    .execute(&pool)
    .await?;

    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkAlertPolicy" ("_id", "version", "projectId", "name", "slug", "isEnabled", "targets")
           VALUES ($1, 1, $2, 'Switch Alerts', $3, true, '{}'::jsonb)"#,
    )
    .bind(policy_id)
    .bind(project)
    .bind(format!("nap-{}", policy_id.simple()))
    .execute(&pool)
    .await?;

    let owned_monitor = Uuid::new_v4();
    let unrelated_monitor = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "networkAlertPolicyId")
           VALUES ($1, 1, $3, 'Owned Mon', $4, 'Ping', $6, $7),
                  ($2, 1, $3, 'Unrelated Mon', $5, 'Ping', $6, NULL)"#,
    )
    .bind(owned_monitor)
    .bind(unrelated_monitor)
    .bind(project)
    .bind(format!("own-{}", owned_monitor.simple()))
    .bind(format!("unrel-{}", unrelated_monitor.simple()))
    .bind(status_id)
    .bind(policy_id)
    .execute(&pool)
    .await?;

    let nap_tbl = find_table("NetworkAlertPolicy").ok_or("NetworkAlertPolicy")?;
    svc.delete_by(
        nap_tbl,
        DeleteBy::by_id(policy_id, InteractionProps::root()),
    )
    .await?;

    let owned_alive: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM "Monitor" WHERE "_id" = $1 AND "deletedAt" IS NULL)"#,
    )
    .bind(owned_monitor)
    .fetch_one(&pool)
    .await?;
    let unrelated_alive: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM "Monitor" WHERE "_id" = $1 AND "deletedAt" IS NULL)"#,
    )
    .bind(unrelated_monitor)
    .fetch_one(&pool)
    .await?;
    assert!(!owned_alive, "owned monitor must be deleted, not orphaned");
    assert!(unrelated_alive, "unrelated monitor must remain intact");
    Ok(())
}

/// `A5-T2-04` (#16811): Read-only MCP credential write guard, active project membership on
/// push verify/unverify/test, default rules seeded on `push_register`, `critical-alert-preferences`
/// contract, and `telegram_verification_info` 400 + verified code redaction.
#[tokio::test]
async fn a5_t2_04_read_only_mcp_push_defaults_membership_and_contracts_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool).await?;
    let pid = project.to_string();
    let user = seed_user(&pool, "Push User", "push-user@example.com").await?;
    let uid = user.to_string();
    let (_, tm_id) = seed_team_and_member(&pool, project, user, true).await?;

    let auth = Arc::new(InMemoryAuthResolver::new("a5-t2-04-secret"));
    auth.set_mcp_oauth_enabled(true);
    auth.add_project(ProjectAuthState {
        project_id: pid.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_global_permissions(
        &uid,
        UserGlobalAccessPermission {
            project_ids: vec![pid.clone()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    auth.set_user_tenant_permissions(
        &uid,
        &pid,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        vec![Uuid::new_v4().to_string()],
    );
    let ro_mcp_tok = "ou_mcp_ro_a5_t2_04";
    auth.add_mcp_token(
        ro_mcp_tok,
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "mcp-ro".to_string(),
            client_name: "RO MCP".to_string(),
            user_id: uid.clone(),
            project_id: pid.clone(),
            can_write: false,
        },
    );
    let user_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: uid.clone(),
        session_id: Some("sess-a5-t2-04".to_string()),
        is_master_admin: false,
        exp: None,
    })?;

    let store = Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret("a5-t2-04-secret"));
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: "a5-t2-04-secret".to_string(),
            ..CoreDomainConfig::default()
        },
        Arc::clone(&auth) as Arc<dyn AuthResolver>,
        Arc::clone(&store) as Arc<dyn CoreStore>,
    ));
    let app = build_router(state);

    let send = |method: Method, uri: &str, token: &str, body: Option<Value>| {
        let app = app.clone();
        let uri = uri.to_string();
        let token = token.to_string();
        let pid = pid.clone();
        async move {
            let req = Request::builder()
                .method(method)
                .uri(uri)
                .header("authorization", format!("Bearer {token}"))
                .header("tenantid", pid)
                .header("content-type", "application/json")
                .body(Body::from(
                    body.map(|v| v.to_string()).unwrap_or_default(),
                ))?;
            let resp = app.oneshot(req).await?;
            let status = resp.status();
            let bytes = resp.into_body().collect().await?.to_bytes();
            let val = serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null);
            Ok::<(StatusCode, Value), Box<dyn std::error::Error>>((status, val))
        }
    };

    // 1. Register push device as normal user -> creates device AND seeds default UserNotificationRule rows!
    let (st, reg) = send(
        Method::POST,
        "/api/user-push/register",
        &user_jwt,
        Some(json!({
            "projectId": pid,
            "deviceToken": "ExponentPushToken[a5-test-token]",
            "deviceType": "ios",
            "deviceName": "Ops iPhone",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{reg}");
    let device_id = reg["deviceId"].as_str().ok_or("missing deviceId")?.to_string();
    let seeded_rules: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserNotificationRule"
           WHERE "projectId" = $1 AND "userId" = $2 AND "userPushId" = $3::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .bind(user)
    .bind(&device_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        seeded_rules > 0,
        "push_register must seed default UserNotificationRule rows"
    );

    // 2. critical-alert-preferences rejects empty payload (400), stores clean prefs without deviceToken,
    //    and returns { success: true, criticalAlertSound, criticalAlertVolume, devicesUpdated }.
    let (st, _) = send(
        Method::POST,
        "/api/user-push/critical-alert-preferences",
        &user_jwt,
        Some(json!({ "deviceToken": "ExponentPushToken[a5-test-token]" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, prefs_body) = send(
        Method::POST,
        "/api/user-push/critical-alert-preferences",
        &user_jwt,
        Some(json!({
            "deviceToken": "ExponentPushToken[a5-test-token]",
            "sound": "klaxon",
            "volume": 85,
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{prefs_body}");
    assert_eq!(
        prefs_body,
        json!({
            "success": true,
            "criticalAlertSound": "klaxon",
            "criticalAlertVolume": 85,
            "devicesUpdated": 1,
        })
    );
    let stored_prefs: Option<Value> = sqlx::query_scalar(
        r#"SELECT "criticalAlertPreferences" FROM "UserPush" WHERE "_id" = $1::uuid"#,
    )
    .bind(&device_id)
    .fetch_optional(&pool)
    .await?
    .flatten();
    if let Some(sp) = stored_prefs {
        assert!(
            sp.get("deviceToken").is_none(),
            "deviceToken must not be persisted inside criticalAlertPreferences"
        );
    }

    // 3. telegram_verification_info: 400 when bot unconfigured, empty code when verified.
    let tg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserTelegram" ("_id", "version", "projectId", "userId", "chatId", "verificationToken", "isVerified")
           VALUES ($1, 1, $2, $3, '998877', 'secret-verify-tok', true)"#,
    )
    .bind(tg_id)
    .bind(project)
    .bind(user)
    .execute(&pool)
    .await?;
    let (st, _) = send(
        Method::POST,
        "/api/user-telegram/verification-info",
        &user_jwt,
        Some(json!({ "itemId": tg_id })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    store
        .set_global_config(GlobalConfigState {
            telegram_bot_username: Some("@OneUptimeBot".to_string()),
            ..GlobalConfigState::default()
        })
        .await?;
    let (st, tg_body) = send(
        Method::POST,
        "/api/user-telegram/verification-info",
        &user_jwt,
        Some(json!({ "itemId": tg_id })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{tg_body}");
    assert_eq!(tg_body["isVerified"], true);
    assert_eq!(tg_body["verificationCode"], "");
    assert_eq!(tg_body["deepLinkUrl"], "");
    assert_eq!(tg_body["startCommand"], "");

    // 4. Read-only MCP credential MUST be refused (403) across EVERY mutating / outbound route!
    for (uri, body) in [
        ("/api/user-push/register", Some(json!({ "deviceToken": "ExponentPushToken[ro]" }))),
        ("/api/user-push/unregister", Some(json!({ "deviceId": device_id }))),
        ("/api/user-push/subscription-change", Some(json!({ "deviceId": device_id, "newDeviceToken": "tok2" }))),
        (&format!("/api/user-push/{device_id}/test-notification"), None),
        ("/api/user-push/critical-alerts", Some(json!({ "isEnabled": false }))),
        ("/api/user-push/critical-alert-preferences", Some(json!({ "sound": "siren" }))),
        (&format!("/api/user-push/{device_id}/verify"), None),
        (&format!("/api/user-push/{device_id}/unverify"), None),
        ("/api/user-telegram/resend-verification-code", Some(json!({ "itemId": tg_id }))),
        ("/api/user-slack/test", Some(json!({ "itemId": Uuid::new_v4() }))),
        ("/api/user-microsoft-teams/test", Some(json!({ "itemId": Uuid::new_v4() }))),
        ("/api/user-mattermost/test", Some(json!({ "itemId": Uuid::new_v4() }))),
        ("/api/user-webhook/test", Some(json!({ "itemId": Uuid::new_v4() }))),
        ("/api/user-notification-setting/reduce-routine-emails", None),
    ] {
        let (st, resp) = send(Method::POST, uri, ro_mcp_tok, body).await?;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "read-only MCP must be rejected on {uri}, got {st}: {resp}"
        );
    }

    // 5. Remove user from project -> push verify/unverify/test-notification MUST refuse!
    sqlx::query(r#"UPDATE "TeamMember" SET "hasAcceptedInvitation" = false WHERE "_id" = $1"#)
        .bind(tm_id)
        .execute(&pool)
        .await?;
    for uri in [
        format!("/api/user-push/{device_id}/verify"),
        format!("/api/user-push/{device_id}/unverify"),
        format!("/api/user-push/{device_id}/test-notification"),
    ] {
        let (st, resp) = send(Method::POST, &uri, &user_jwt, None).await?;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "removed project member must be rejected on {uri}, got {st}: {resp}"
        );
    }
    Ok(())
}

/// `A5-T2-07` (#16814), `A5-T2-14` (#16821 core relay), & `A5-T5-04` (#16863 core half):
/// - `TeamMemberHooks` invokes `PublicNoteApproverReconcilerRelay` on accepted create/accept/delete
///   (and NOT on pending create/delete).
/// - `TeamMemberHooks` deletion runs `leave_project_with_deps`: deletes escalation-rule users and
///   active overrides through `PgService` (firing delete hooks), re-resolves schedules including
///   overridden colleagues, invokes `ScheduleRosterRefresherRelay`, bumps `ON_DUTY_POLICIES_CACHE_NAMESPACE`,
///   and purges user + rotated shared calendar feed caches!
/// - `TeamMemberHooks` gates SCIM Push Groups lock on `is_feature_active("scim")`.
#[tokio::test]
async fn a5_t2_07_14_and_t5_04_team_member_leave_reconciler_and_scim_gate() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cache = Arc::new(LocalCacheBackend::new(256));
    let hook_cache: Arc<dyn HookCache> = cache.clone();
    let reconciler = Arc::new(RecordingApproverReconciler::default());
    let reconciler_relay = PublicNoteApproverReconcilerRelay::new();
    reconciler_relay.fill(Arc::clone(&reconciler) as Arc<dyn PublicNoteApproverReconciler>);
    let roster_refresher = Arc::new(RecordingScheduleRefresher::default());
    let roster_relay = ScheduleRosterRefresherRelay::new();
    roster_relay.fill(Arc::clone(&roster_refresher) as Arc<dyn ScheduleRosterRefresher>);

    let esc_rule_deletes = Arc::new(AtomicUsize::new(0));
    let override_deletes = Arc::new(AtomicUsize::new(0));

    let mut registry = PgHookRegistry::new();
    let deps = CoreHookDeps {
        public_note_approver_reconciler: Some(reconciler_relay.clone()),
        enterprise_features: Some(Arc::new(CommunityEditionFeatures)),
        hook_cache: Some(Arc::clone(&hook_cache)),
        schedule_roster_refresher: Some(roster_relay),
        ..CoreHookDeps::default()
    };
    register_model_hooks_with_deps(&mut registry, deps)?;
    registry.register_additional(
        "OnCallDutyPolicyEscalationRuleUser",
        Arc::new(CountingDeleteHook(Arc::clone(&esc_rule_deletes))),
    )?;
    registry.register_additional(
        "OnCallDutyPolicyUserOverride",
        Arc::new(CountingDeleteHook(Arc::clone(&override_deletes))),
    )?;
    let ce_svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );

    let project = seed_project(&pool).await?;
    let owner = seed_user(&pool, "Owner", "owner-t7@example.com").await?;
    let leaver = seed_user(&pool, "Leaver", "leaver-t7@example.com").await?;
    let colleague = seed_user(&pool, "Colleague", "colleague-t7@example.com").await?;
    let (team_id, _) = seed_team_and_member(&pool, project, owner, true).await?;
    seed_team_and_member(&pool, project, colleague, true).await?;

    // A5-T5-04: With ProjectSCIM.enablePushGroups = true under CE (scim inactive),
    // non-root invite & delete SUCCEED (no permanent deadlock!).
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM" ("_id", "version", "projectId", "name", "bearerToken", "enablePushGroups")
           VALUES ($1, 1, $2, 'SCIM', 'tok', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(&pool)
    .await?;

    let tm_tbl = find_table("TeamMember").ok_or("TeamMember")?;
    let owner_p = owner_props(owner, project);
    let leaver_p = owner_props(leaver, project);

    // Pending invite -> succeeds under CE, does NOT trigger PublicNoteApproverReconciler.
    let pending_tm = ce_svc
        .create(
            tm_tbl,
            obj(json!({
                "projectId": project,
                "teamId": team_id,
                "userId": leaver,
                "hasAcceptedInvitation": false,
            }))?,
            &owner_p,
            vec![],
        )
        .await?
        .record;
    let leaver_tm_id = id_of(&pending_tm)?;
    assert_eq!(reconciler.projects.lock().len(), 0);

    // Accepting invitation -> triggers PublicNoteApproverReconciler!
    ce_svc
        .update_by(
            tm_tbl,
            UpdateBy::by_id(
                leaver_tm_id,
                obj(json!({ "hasAcceptedInvitation": true }))?,
                leaver_p,
            ),
        )
        .await?;
    assert_eq!(reconciler.projects.lock().len(), 1);
    assert_eq!(reconciler.projects.lock()[0], vec![project]);

    // Seed on-call policy, escalation rule user, leaver's schedule, colleague's schedule + active override,
    // calendar feeds, and Valkey/cache keys!
    let policy_id = Uuid::new_v4();
    let esc_rule_id = Uuid::new_v4();
    let leaver_sched = Uuid::new_v4();
    let colleague_sched = Uuid::new_v4();
    let layer_id = Uuid::new_v4();
    let colleague_layer = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'OnCall', $3)"#,
    )
    .bind(policy_id)
    .bind(project)
    .bind(format!("ocp-{}", policy_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order")
           VALUES ($1, 1, $2, $3, 'Step 1', 1)"#,
    )
    .bind(esc_rule_id)
    .bind(project)
    .bind(policy_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(policy_id)
    .bind(esc_rule_id)
    .bind(leaver)
    .execute(&pool)
    .await?;
    for (sid, name) in [(leaver_sched, "Leaver Sched"), (colleague_sched, "Colleague Sched")] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug", "shiftConfigVersion")
               VALUES ($1, 1, $2, $3, $4, 1)"#,
        )
        .bind(sid)
        .bind(project)
        .bind(name)
        .bind(format!("s-{}", sid.simple()))
        .execute(&pool)
        .await?;
    }
    for (lid, sid) in [(layer_id, leaver_sched), (colleague_layer, colleague_sched)] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "version", "projectId", "onCallDutyPolicyScheduleId", "name", "order", "startsAt", "handOffTime", "rotation")
               VALUES ($1, 1, $2, $3, 'L1', 1, NOW() - interval '2 days', NOW() - interval '2 days', $4)"#,
        )
        .bind(lid)
        .bind(project)
        .bind(sid)
        .bind(json!({ "_type": "Recurring", "value": { "intervalType": "Day", "intervalCount": { "_type": "PositiveNumber", "value": 1 } } }))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "version", "projectId", "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId", "userId", "order")
           VALUES ($1, 1, $3, $4, $6, $8, 1), ($2, 1, $3, $5, $7, $9, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(leaver_sched)
    .bind(colleague_sched)
    .bind(layer_id)
    .bind(colleague_layer)
    .bind(leaver)
    .bind(colleague)
    .execute(&pool)
    .await?;

    // Active override routing colleague's alerts to leaver -> deleting leaver must delete via PgService
    // AND refresh colleague_sched too!
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyUserOverride" ("_id", "version", "projectId", "overrideUserId", "routeAlertsToUserId", "startsAt", "endsAt")
           VALUES ($1, 1, $2, $3, $4, NOW() - interval '1 hour', NOW() + interval '4 hours')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(colleague)
    .bind(leaver)
    .execute(&pool)
    .await?;

    // Calendar feeds + cached entries in cache.
    sqlx::query(
        r#"INSERT INTO "UserOnCallCalendarFeed" ("_id", "version", "projectId", "userId", "isEnabled", "token", "tokenHash", "tokenHint")
           VALUES ($1, 1, $2, $3, true, 'u-tok', 'u-hash', 'utok')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(leaver)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleCalendarFeed" ("_id", "version", "projectId", "onCallDutyPolicyScheduleId", "isEnabled", "rotateWhenMemberLeaves", "token", "tokenHash", "tokenHint")
           VALUES ($1, 1, $2, $3, true, true, 's-tok', 's-hash', 'stok')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(leaver_sched)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ProjectOnCallCalendarFeed" ("_id", "version", "projectId", "isEnabled", "rotateWhenMemberLeaves", "token", "tokenHash", "tokenHint")
           VALUES ($1, 1, $2, true, true, 'p-tok', 'p-hash', 'ptok')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(&pool)
    .await?;

    let user_cal_key = oncall_user_calendar_cache_key(&project.to_string(), &leaver.to_string());
    let sched_cal_key = oncall_schedule_calendar_cache_key(&leaver_sched.to_string());
    let proj_cal_key = oncall_project_calendar_cache_key(&project.to_string());
    for k in [&user_cal_key, &sched_cal_key, &proj_cal_key] {
        cache.set(k, "cached-ical".to_string(), Duration::from_secs(60)).await?;
    }

    // Delete leaver's TeamMember row (allowed under CE even with ProjectSCIM.enablePushGroups = true).
    ce_svc
        .delete_by(tm_tbl, DeleteBy::by_id(leaver_tm_id, owner_p.clone()))
        .await?;

    // Verify ALL A5-T2-07 & A5-T2-14 assertions:
    assert_eq!(esc_rule_deletes.load(Ordering::SeqCst), 1, "escalation rule user must be deleted via PgService");
    assert_eq!(override_deletes.load(Ordering::SeqCst), 1, "active override must be deleted via PgService");
    let refreshed: Vec<Uuid> = roster_refresher.calls.lock().iter().map(|c| c.1).collect();
    assert!(refreshed.contains(&leaver_sched), "leaver schedule must be refreshed");
    assert!(refreshed.contains(&colleague_sched), "overridden colleague schedule must be refreshed");
    assert!(cache.get(&user_cal_key).await?.is_none(), "user calendar cache must be purged");
    assert!(cache.get(&sched_cal_key).await?.is_none(), "rotated schedule calendar cache must be purged");
    assert!(cache.get(&proj_cal_key).await?.is_none(), "rotated project calendar cache must be purged");
    let gen_key = format_cache_key(ON_DUTY_POLICIES_CACHE_NAMESPACE, &project.to_string());
    assert!(cache.get(&gen_key).await?.is_some(), "OnDutyPoliciesCache must be invalidated");
    assert_eq!(reconciler.projects.lock().len(), 2, "accepted member deletion must reconcile public notes");

    // Verify active SCIM DOES block non-root TeamMember invite (A5-T5-04).
    let mut ee_registry = PgHookRegistry::new();
    register_model_hooks_with_deps(
        &mut ee_registry,
        CoreHookDeps {
            enterprise_features: Some(Arc::new(ScimActiveFeatures)),
            ..CoreHookDeps::default()
        },
    )?;
    let ee_svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: ee_registry,
            ..PgServiceConfig::default()
        },
    );
    assert!(ee_svc
        .create(
            tm_tbl,
            obj(json!({
                "projectId": project,
                "teamId": team_id,
                "userId": leaver,
            }))?,
            &owner_p,
            vec![],
        )
        .await
        .is_err());
    Ok(())
}

/// `A5-T2-10` (probe-tie half): `MonitorProbeTieFollowUpHooks` ties & unties automatic
/// `Monitor.networkDeviceId` and writes `MonitorFeed` entries on `MonitorProbe` create & delete.
#[tokio::test]
async fn a5_t2_10_monitor_probe_tie_follow_up_ties_and_unties_monitor() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mut registry = PgHookRegistry::new();
    let base_deps = ModelHookDeps::new().with_postgres(pool.clone());
    register_base_model_hooks(&mut registry, &base_deps)?;
    registry.register_additional("MonitorProbe", Arc::new(MonitorProbeTieFollowUpHooks))?;
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );

    let project = seed_project(&pool).await?;
    let user = seed_user(&pool, "Tie Owner", "tie@example.com").await?;
    seed_team_and_member(&pool, project, user, true).await?;
    let props = owner_props(user, project);

    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "connectionStatus", "isGlobalProbe")
           VALUES ($1, 1, $2, 'LAN Probe', $3, 'k-lan', '1.0.0', 'Connected', false)"#,
    )
    .bind(probe_id)
    .bind(project)
    .bind(format!("lan-{}", probe_id.simple()))
    .execute(&pool)
    .await?;

    let device_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "probeId")
           VALUES ($1, 1, $2, 'Core Switch', $3, '10.20.30.40', $4)"#,
    )
    .bind(device_id)
    .bind(project)
    .bind(format!("sw-{}", device_id.simple()))
    .bind(probe_id)
    .execute(&pool)
    .await?;

    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES ($1, 1, $2, 'Operational', 'op-tie', '#22c55e', 1, true)"#,
    )
    .bind(status_id)
    .bind(project)
    .execute(&pool)
    .await?;

    let monitor_id = Uuid::new_v4();
    let monitor_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "monitorDestination": { "_type": "IP", "value": "10.20.30.40" }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, 'Ping Core Switch', $3, 'Ping', $4, $5)"#,
    )
    .bind(monitor_id)
    .bind(project)
    .bind(format!("ping-{}", monitor_id.simple()))
    .bind(status_id)
    .bind(monitor_steps)
    .execute(&pool)
    .await?;

    let mp_tbl = find_table("MonitorProbe").ok_or("MonitorProbe")?;
    let mp = svc
        .create(
            mp_tbl,
            obj(json!({
                "projectId": project,
                "monitorId": monitor_id,
                "probeId": probe_id,
                "isEnabled": true,
            }))?,
            &props,
            vec![],
        )
        .await?
        .record;
    let mp_id = id_of(&mp)?;

    let (tied_dev, tie_src): (Option<Uuid>, Option<String>) = sqlx::query_as(
        r#"SELECT "networkDeviceId", "networkDeviceTieSource" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(monitor_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(tied_dev, Some(device_id));
    assert_eq!(tie_src.as_deref(), Some("Automatic"));

    // Deleting the probe unties the automatic tie when the device is scoped to a site/probe!
    // Give the device a site owned by probe_id so once probe_id is removed it is no longer seen.
    let site_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "probeId", "nextRollupDueAt")
           VALUES ($1, 1, $2, 'Branch', $3, $4, NOW())"#,
    )
    .bind(site_id)
    .bind(project)
    .bind(format!("branch-{}", site_id.simple()))
    .bind(probe_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "NetworkDevice" SET "siteId" = $2 WHERE "_id" = $1"#)
        .bind(device_id)
        .bind(site_id)
        .execute(&pool)
        .await?;

    svc.delete_by(mp_tbl, DeleteBy::by_id(mp_id, props.clone()))
        .await?;
    let untied_dev: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "networkDeviceId" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(monitor_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(untied_dev, None);

    let feed_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "MonitorFeed" WHERE "monitorId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(monitor_id)
    .fetch_one(&pool)
    .await?;
    assert!(feed_count >= 2, "tie and untie must both write MonitorFeed entries");
    Ok(())
}

/// `A5-T2-17` (#16824) & `A5-T2-19` (#16826):
/// - `NetworkControllerConnectionHooks` forgets controller readings & refreshes manufacturer on delete.
/// - `DeviceManagementConnectionHooks` resolves connection-only alerts on disable, releases
///   Inventory hosts in `on_before_delete` before cascade delete, resolves alerts, disables
///   active monitoring, and writes `MonitorFeed` on delete.
/// - `CustomNotificationChannelHooks` preserves `deliveryHealth` on unchanged saves, resets
///   on `mqttRetain` / `mqttClientIdPrefix` change, applies MQTT defaults, and blocks SSRF brokers.
#[tokio::test]
async fn a5_t2_17_connections_cleanup_and_a5_t2_19_custom_channel_mqtt() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mut registry = PgHookRegistry::new();
    register_model_hooks_with_deps(&mut registry, CoreHookDeps::default())?;
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );

    let project = seed_project(&pool).await?;
    let user = seed_user(&pool, "Conn Admin", "conn-admin@example.com").await?;
    seed_team_and_member(&pool, project, user, true).await?;
    let props = owner_props(user, project);

    // --- 1. A5-T2-17a: NetworkControllerConnection delete forgets controller readings ---
    let ncc_tbl = find_table("NetworkControllerConnection").ok_or("NetworkControllerConnection")?;
    let ncc = svc
        .create(
            ncc_tbl,
            obj(json!({
                "projectId": project,
                "provider": "meraki",
                "name": "Meraki HQ",
                "config": { "region": "global", "organizationId": "org-123", "readIntervalInMinutes": 15 },
                "secrets": { "apiKey": "meraki-secret" },
            }))?,
            &props,
            vec![],
        )
        .await?
        .record;
    let ncc_id = id_of(&ncc)?;

    let net_dev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "discoveredDetails")
           VALUES ($1, 1, $2, 'AP-1', $3, '10.0.0.9', $4)"#,
    )
    .bind(net_dev)
    .bind(project)
    .bind(format!("ap-{}", net_dev.simple()))
    .bind(json!({
        "controller": { "readBy": { "id": ncc_id.to_string() }, "manufacturer": "Cisco Meraki" },
        "controllerLinks": { "readBy": { "id": ncc_id.to_string() }, "links": [] },
        "snmp": { "sysName": "ap-1" }
    }))
    .execute(&pool)
    .await?;

    svc.delete_by(ncc_tbl, DeleteBy::by_id(ncc_id, props.clone()))
        .await?;
    let details: Value = sqlx::query_scalar(
        r#"SELECT "discoveredDetails" FROM "NetworkDevice" WHERE "_id" = $1"#,
    )
    .bind(net_dev)
    .fetch_one(&pool)
    .await?;
    assert!(details.get("controller").is_none());
    assert!(details.get("controllerLinks").is_none());
    assert!(details.get("snmp").is_some());

    // --- 2. A5-T2-17b: DeviceManagementConnection disable + delete cleanup ---
    let dmc_tbl = find_table("DeviceManagementConnection").ok_or("DeviceManagementConnection")?;
    let dmc = svc
        .create(
            dmc_tbl,
            obj(json!({
                "projectId": project,
                "provider": "esper",
                "name": "Esper Fleet",
                "isEnabled": true,
                "config": { "tenant": "acme-esper", "readIntervalInMinutes": 15 },
                "secrets": { "apiKey": "esper-key" },
            }))?,
            &props,
            vec![],
        )
        .await?
        .record;
    let dmc_id = id_of(&dmc)?;

    // Seed AlertState (Open + Resolved), MonitorStatus, connection-only Monitor, and open Alert.
    let alert_open = Uuid::new_v4();
    let alert_resolved = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $3, 'Triggered', 'trig-dmc', '#ef4444', 1, true, false),
                  ($2, 1, $3, 'Resolved', 'res-dmc', '#22c55e', 2, false, true)"#,
    )
    .bind(alert_open)
    .bind(alert_resolved)
    .bind(project)
    .execute(&pool)
    .await?;
    let alert_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'crit-dmc', '#ef4444', 1)"#,
    )
    .bind(alert_sev)
    .bind(project)
    .execute(&pool)
    .await?;
    let mon_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES ($1, 1, $2, 'Operational', 'op-dmc', '#22c55e', 1, true)"#,
    )
    .bind(mon_status)
    .bind(project)
    .execute(&pool)
    .await?;

    let criteria_id = "crit-conn-age";
    let conn_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-conn",
                    "data": {
                        "metricMonitor": {
                            "metricViewConfig": {
                                "queryConfigs": [{
                                    "metricQueryData": {
                                        "filterData": {
                                            "metricName": "oneuptime.managed_device.connection.read.age",
                                            "attributes": {
                                                "oneuptime.managed_device.connection.id": dmc_id.to_string()
                                            }
                                        }
                                    }
                                }]
                            }
                        },
                        "monitorCriteria": {
                            "_type": "MonitorCriteria",
                            "value": {
                                "monitorCriteriaInstanceArray": [{
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": criteria_id,
                                        "createAlerts": true,
                                        "alerts": [{
                                            "id": "tpl-alert-1",
                                            "autoResolveAlert": true
                                        }]
                                    }
                                }]
                            }
                        }
                    }
                }
            }]
        }
    });
    let conn_mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "monitorSteps", "disableActiveMonitoring")
           VALUES ($1, 1, $2, 'Esper Stopped Reading', $3, 'Metrics', $4, $5, false)"#,
    )
    .bind(conn_mon_id)
    .bind(project)
    .bind(format!("esper-mon-{}", conn_mon_id.simple()))
    .bind(mon_status)
    .bind(conn_steps)
    .execute(&pool)
    .await?;

    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "monitorId",
               "currentAlertStateId", "alertSeverityId", "createdCriteriaId", "alertNumber")
           VALUES ($1, 1, $2, 'Esper connection stale', $3, $4, $5, $6, 1)"#,
    )
    .bind(alert_id)
    .bind(project)
    .bind(conn_mon_id)
    .bind(alert_open)
    .bind(alert_sev)
    .bind(criteria_id)
    .execute(&pool)
    .await?;

    // Turn connection off -> creates AlertStateTimeline moving alert to Resolved with turned-off cause!
    svc.update_by(
        dmc_tbl,
        UpdateBy::by_id(dmc_id, obj(json!({ "isEnabled": false }))?, props.clone()),
    )
    .await?;
    let tl_cause: Option<String> = sqlx::query_scalar(
        r#"SELECT "rootCause" FROM "AlertStateTimeline"
           WHERE "alertId" = $1 AND "alertStateId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(alert_id)
    .bind(alert_resolved)
    .fetch_optional(&pool)
    .await?
    .flatten();
    assert!(
        tl_cause
            .as_deref()
            .is_some_and(|c| c.contains("turned off the device management connection")),
        "expected turned-off resolution timeline, got {tl_cause:?}"
    );

    // Seed a ManagedDevice linked to an import-only InventoryItem host, then delete connection!
    let host_item_id = Uuid::new_v4();
    let md_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "InventoryItem" ("_id", "version", "projectId", "entityType", "entityKey",
               "source", "resourceType", "resourceId", "displayName", "descriptiveAttributes", "isArchived")
           VALUES ($1, 1, $2, 'host', $3, 'inventory', 'ManagedDevice', $4, 'Kiosk 1', $5, false)"#,
    )
    .bind(host_item_id)
    .bind(project)
    .bind(format!("host-key-{}", host_item_id.simple()))
    .bind(md_id)
    .bind(json!({ "os.name": "Android" }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ManagedDevice" ("_id", "version", "projectId", "connectionId", "providerDeviceId",
               "inventoryItemId", "inventoryMatch", "inventoryAttributes")
           VALUES ($1, 1, $2, $3, 'esper-dev-1', $4, 'created', $5)"#,
    )
    .bind(md_id)
    .bind(project)
    .bind(dmc_id)
    .bind(host_item_id)
    .bind(json!({ "attributes": { "os.name": "Android" }, "displayName": "Kiosk 1" }))
    .execute(&pool)
    .await?;

    svc.delete_by(dmc_tbl, DeleteBy::by_id(dmc_id, props.clone()))
        .await?;
    let host_still_exists: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM "InventoryItem" WHERE "_id" = $1)"#,
    )
    .bind(host_item_id)
    .fetch_one(&pool)
    .await?;
    assert!(!host_still_exists, "import-only InventoryItem host must be released before cascade delete");

    let mon_disabled: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("disableActiveMonitoring", false) FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(conn_mon_id)
    .fetch_one(&pool)
    .await?;
    assert!(mon_disabled, "monitor reading only deleted connection must be disabled");

    let feed_md: Option<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "MonitorFeed" WHERE "monitorId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(conn_mon_id)
    .fetch_optional(&pool)
    .await?
    .flatten();
    assert!(
        feed_md
            .as_deref()
            .is_some_and(|m| m.contains("Monitoring was turned off")),
        "expected MonitorFeed entry on connection deletion, got {feed_md:?}"
    );

    // --- 3. A5-T2-19: CustomNotificationChannelHooks deliveryHealth preservation & MQTT rules ---
    let cnc_tbl = find_table("CustomNotificationChannel").ok_or("CustomNotificationChannel")?;
    // SSRF loopback broker refused.
    assert!(svc
        .create(
            cnc_tbl,
            obj(json!({
                "projectId": project,
                "name": "SSRF MQTT",
                "transport": "mqtt",
                "mqttBrokerUrl": "mqtt://127.0.0.1:1883",
            }))?,
            &props,
            vec![],
        )
        .await
        .is_err());

    // Valid private LAN MQTT channel receives default topic template & QoS 1.
    let mqtt = svc
        .create(
            cnc_tbl,
            obj(json!({
                "projectId": project,
                "name": "Plant MQTT",
                "transport": "mqtt",
                "mqttBrokerUrl": "mqtt://10.0.0.5:1883",
                "mqttRetain": false,
                "mqttClientIdPrefix": "plant-one",
            }))?,
            &props,
            vec![],
        )
        .await?
        .record;
    let mqtt_id = id_of(&mqtt)?;
    assert_eq!(
        mqtt.get("mqttTopicTemplate").and_then(Value::as_str),
        Some(DEFAULT_MQTT_TOPIC_TEMPLATE)
    );
    assert_eq!(mqtt.get("mqttQos").and_then(Value::as_i64), Some(1));

    // Stamp deliveryHealth in DB.
    sqlx::query(
        r#"UPDATE "CustomNotificationChannel"
           SET "deliveryHealth" = '{"status":"healthy"}'::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(mqtt_id)
    .execute(&pool)
    .await?;

    // Unchanged save (same values sent back by edit form) MUST preserve deliveryHealth!
    svc.update_by(
        cnc_tbl,
        UpdateBy::by_id(
            mqtt_id,
            obj(json!({
                "name": "Plant MQTT Renamed",
                "transport": "mqtt",
                "mqttBrokerUrl": "mqtt://10.0.0.5:1883",
                "mqttTopicTemplate": DEFAULT_MQTT_TOPIC_TEMPLATE,
                "mqttQos": 1,
                "mqttRetain": false,
                "mqttClientIdPrefix": "plant-one",
            }))?,
            props.clone(),
        ),
    )
    .await?;
    let health_preserved: Option<Value> = sqlx::query_scalar(
        r#"SELECT "deliveryHealth" FROM "CustomNotificationChannel" WHERE "_id" = $1"#,
    )
    .bind(mqtt_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        health_preserved.is_some(),
        "unchanged edit save must preserve deliveryHealth"
    );

    // Changing `mqttRetain` MUST reset deliveryHealth to NULL!
    svc.update_by(
        cnc_tbl,
        UpdateBy::by_id(mqtt_id, obj(json!({ "mqttRetain": true }))?, props.clone()),
    )
    .await?;
    let health_reset: Option<Value> = sqlx::query_scalar(
        r#"SELECT "deliveryHealth" FROM "CustomNotificationChannel" WHERE "_id" = $1"#,
    )
    .bind(mqtt_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        health_reset.is_none(),
        "changing mqttRetain must reset deliveryHealth to NULL"
    );

    // Re-stamp deliveryHealth, then changing `mqttClientIdPrefix` MUST also reset it!
    sqlx::query(
        r#"UPDATE "CustomNotificationChannel"
           SET "deliveryHealth" = '{"status":"healthy"}'::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(mqtt_id)
    .execute(&pool)
    .await?;
    svc.update_by(
        cnc_tbl,
        UpdateBy::by_id(
            mqtt_id,
            obj(json!({ "mqttClientIdPrefix": "plant-two" }))?,
            props,
        ),
    )
    .await?;
    let health_reset2: Option<Value> = sqlx::query_scalar(
        r#"SELECT "deliveryHealth" FROM "CustomNotificationChannel" WHERE "_id" = $1"#,
    )
    .bind(mqtt_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        health_reset2.is_none(),
        "changing mqttClientIdPrefix must reset deliveryHealth to NULL"
    );
    Ok(())
}
