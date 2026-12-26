//! Live PostgreSQL integration tests for `UserWebAuthnHooks`, `DashboardHooks`, `FormHooks`,
//! and `RunbookHooks`.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::LocalCacheBackend;
use ou_crypto::ENCRYPTED_VALUE_PREFIX;
use ou_db_pg::service::{
    CountByGroupExecRequest, CountByGroupResult, CountExecRequest, DeleteExecRequest,
    DeleteExecResult, FindExecRequest, InsertExecRequest, InsertExecResult, LockListExecRequest,
    LockedList, PgExecutor, UpdateExecRequest,
};
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, InteractionProps, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, PlanType, RbacEngine, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::dashboard::{
    assert_dashboard_write_values, count_dashboard_components, dashboard_component_entries,
    dashboard_component_id, dashboard_component_ids, unwrap_dashboard_view_config,
    with_dashboard_arguments_read, DASHBOARD_AUTO_REFRESH_PROBLEM, DASHBOARD_THEME_PROBLEM,
    DASHBOARD_TIME_RANGE_PROBLEM, FREE_PLAN_DASHBOARD_LIMIT_MESSAGE,
};
use ou_model_hooks::form::{
    get_default_form_fields, validate_form_fields, validate_form_ip_allowlist,
    validate_form_target_settings, validate_form_templates, FormHooks, FormTargetType,
    FORM_SHARE_KEY_MESSAGE, FORM_TARGET_TYPE_MESSAGE,
};
use ou_model_hooks::runbook::{
    check_trigger_settings, holds_step_that_runs, is_webhook_secret_key_shape,
    steps_that_run_refusal, validate_and_normalize_cron, FiveFieldCron, RunbookHooks,
    RUNBOOK_SCHEDULE_NEEDS_CRON_MESSAGE,
};
use ou_model_hooks::user_web_authn::WEBAUTHN_ADDED_BY_REGISTRATION_ONLY_MESSAGE;
use ou_model_hooks::{register_model_hooks, HookCache, ModelHookDeps};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use ou_tz::Tz;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct TestHarness {
    service: PgService,
    cache: Arc<dyn HookCache>,
    project_id: Uuid,
    other_project_id: Uuid,
    user_id: Uuid,
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("missing table descriptor: {name}"))
}

fn row(v: Value) -> PgRow {
    v.as_object().cloned().unwrap_or_default()
}

fn owner_props(user_id: Uuid, project_id: Uuid, plan: Option<PlanType>) -> InteractionProps {
    let mut props = InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
    props.current_plan = plan;
    let mut tenants = HashMap::new();
    tenants.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props.user_tenant_access_permission = tenants;
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![project_id.to_string()],
        global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
    });
    props
}

async fn seed_reauth(cache: &Arc<dyn HookCache>, session_id: &str, user_id: Uuid) -> TestResult {
    cache
        .set(
            &format!(
                "reauthentication:confirmed:{}",
                session_id.to_ascii_lowercase()
            ),
            json!({
                "userId": user_id.to_string().to_ascii_lowercase(),
                "confirmedAt": Utc::now().timestamp_millis(),
            })
            .to_string(),
            Duration::from_secs(600),
        )
        .await?;
    Ok(())
}

async fn build_harness(
    pool: &PgPool,
    billing_enabled: bool,
) -> Result<TestHarness, Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();

    for (pid, name) in [(project_id, "HooksCo"), (other_project_id, "OtherCo")] {
        sqlx::query("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ($1, 1, $2, $3)")
            .bind(pid)
            .bind(name)
            .bind(format!("proj-{}", pid.simple()))
            .execute(pool)
            .await?;
    }

    sqlx::query(
        "INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ($1, 1, 'Alice', $2, $3)",
    )
    .bind(user_id)
    .bind(format!("alice-{}@example.com", user_id.simple()))
    .bind(format!("alice-{}", user_id.simple()))
    .execute(pool)
    .await?;

    let team_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ($1, 1, $2, 'Core', $3)",
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("core-{}", team_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO \"TeamMember\" (_id, version, \"projectId\", \"teamId\", \"userId\", \"hasAcceptedInvitation\") \
         VALUES ($1, 1, $2, $3, $4, true)",
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    let cache: Arc<dyn HookCache> = Arc::new(LocalCacheBackend::new(1024));
    let deps = ModelHookDeps::new()
        .with_billing_enabled(billing_enabled)
        .with_postgres(pool.clone())
        .with_cache(Arc::clone(&cache));

    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &deps)?;

    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            rbac: RbacEngine::new().with_billing_enabled(billing_enabled),
            hooks,
            ..PgServiceConfig::default()
        },
    );

    Ok(TestHarness {
        service,
        cache,
        project_id,
        other_project_id,
        user_id,
    })
}

// ---------------------------------------------------------------------------
// 1. UserWebAuthnHooks
// ---------------------------------------------------------------------------

#[tokio::test]
async fn user_web_authn_create_update_reauth_and_last_second_factor_guard() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool, false).await?;
    let webauthn_tbl = table("UserWebAuthn")?;
    let totp_tbl = table("UserTotpAuth")?;

    let session_id = Uuid::new_v4().to_string();
    let mut alice_props = InteractionProps::for_user(h.user_id.to_string(), None::<String>);
    alice_props.session_id = Some(session_id.clone());
    alice_props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![h.project_id.to_string()],
        global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
    });

    // Non-root direct create is refused (keys are only added via browser registration).
    let non_root_create = h
        .service
        .create(
            webauthn_tbl,
            row(json!({
                "name": "Forged Passkey",
                "credentialId": "cred-forged",
                "publicKey": "pk-forged",
                "counter": "0",
                "isVerified": true,
            })),
            &alice_props,
            vec![],
        )
        .await;
    assert_eq!(
        non_root_create.err(),
        Some(DbError::BadData(
            WEBAUTHN_ADDED_BY_REGISTRATION_ONLY_MESSAGE.to_string()
        ))
    );

    // Root create without props.user_id is refused.
    let root_no_user = h
        .service
        .create(
            webauthn_tbl,
            row(json!({
                "name": "Orphan Key",
                "credentialId": "cred-orphan",
                "publicKey": "pk-orphan",
                "counter": "0",
            })),
            &InteractionProps::root(),
            vec![],
        )
        .await;
    assert!(matches!(root_no_user, Err(DbError::BadData(_))));

    // Root create with props.user_id stamps userId and forces isVerified = true.
    let mut root_for_alice = InteractionProps::root();
    root_for_alice.user_id = Some(h.user_id.to_string());

    let passkey = h
        .service
        .create(
            webauthn_tbl,
            row(json!({
                "name": "MacBook Passkey",
                "credentialId": "cred-passkey-1",
                "publicKey": "pk-passkey-1",
                "counter": "0",
                "isPasskey": true,
                "isVerified": false,
            })),
            &root_for_alice,
            vec![],
        )
        .await?
        .record;
    let passkey_id = Uuid::parse_str(
        passkey
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing passkey _id")?,
    )?;
    assert_eq!(passkey.get("isVerified"), Some(&Value::Bool(true)));
    assert_eq!(
        passkey.get("userId").and_then(Value::as_str),
        Some(h.user_id.to_string().as_str())
    );

    // Non-root cannot directly update credential fields (BadData), but CAN rename `name`.
    let bad_update = h
        .service
        .update_by(
            webauthn_tbl,
            UpdateBy::by_id(
                passkey_id,
                row(json!({ "publicKey": "tampered" })),
                alice_props.clone(),
            ),
        )
        .await;
    assert!(matches!(
        bad_update,
        Err(DbError::BadData(msg)) if msg.contains("cannot be updated directly")
    ));
    assert_eq!(
        h.service
            .update_by(
                webauthn_tbl,
                UpdateBy::by_id(
                    passkey_id,
                    row(json!({ "name": "Work Laptop Passkey" })),
                    alice_props.clone(),
                ),
            )
            .await?,
        1
    );

    // Master admin rename requires AdminChange reauthentication.
    let admin_session = Uuid::new_v4().to_string();
    let mut admin_props = InteractionProps::master_admin(Some(h.user_id.to_string()));
    admin_props.session_id = Some(admin_session.clone());
    let admin_unconfirmed = h
        .service
        .update_by(
            webauthn_tbl,
            UpdateBy::by_id(
                passkey_id,
                row(json!({ "name": "Admin Renamed" })),
                admin_props.clone(),
            ),
        )
        .await;
    assert_eq!(
        admin_unconfirmed.err(),
        Some(DbError::ReauthenticationRequired {
            message: "Confirm it's you before you make this change, then try again.".to_string(),
            purpose: "AdminChange".to_string(),
        })
    );
    seed_reauth(&h.cache, &admin_session, h.user_id).await?;
    assert_eq!(
        h.service
            .update_by(
                webauthn_tbl,
                UpdateBy::by_id(
                    passkey_id,
                    row(json!({ "name": "Admin Renamed" })),
                    admin_props,
                ),
            )
            .await?,
        1
    );

    // Deleting a verified passkey without OwnSignIn reauth returns ReauthenticationRequired
    // (even while enableTwoFactorAuth is false, matching Passkeys.spec.ts:1102).
    let del_unconfirmed = h
        .service
        .delete_by(
            webauthn_tbl,
            DeleteBy::by_id(passkey_id, alice_props.clone()),
        )
        .await;
    assert_eq!(
        del_unconfirmed.err(),
        Some(DbError::ReauthenticationRequired {
            message: "Confirm it's you before you change how you sign in, then try again."
                .to_string(),
            purpose: "OwnSignIn".to_string(),
        })
    );

    // Confirm OwnSignIn -> deleting the passkey while 2FA is off succeeds!
    seed_reauth(&h.cache, &session_id, h.user_id).await?;
    assert_eq!(
        h.service
            .delete_by(
                webauthn_tbl,
                DeleteBy::by_id(passkey_id, alice_props.clone())
            )
            .await?,
        1
    );

    // Now create a security key and enable master-admin required 2FA via GlobalConfig
    // (while User.enableTwoFactorAuth stays false) to verify the master-admin 2FA guard!
    let sec_key = h
        .service
        .create(
            webauthn_tbl,
            row(json!({
                "name": "YubiKey 5",
                "credentialId": "cred-yubikey-1",
                "publicKey": "pk-yubikey-1",
                "counter": "0",
                "isPasskey": false,
            })),
            &root_for_alice,
            vec![],
        )
        .await?
        .record;
    let sec_key_id = Uuid::parse_str(
        sec_key
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing security key _id")?,
    )?;

    sqlx::query("UPDATE \"User\" SET \"isMasterAdmin\" = true WHERE _id = $1")
        .bind(h.user_id)
        .execute(&pool)
        .await?;
    let gc_tbl = table("GlobalConfig")?;
    sqlx::query("DELETE FROM \"GlobalConfig\"")
        .execute(&pool)
        .await?;
    h.service
        .create(
            gc_tbl,
            row(json!({ "requireTwoFactorAuthForMasterAdmins": true })),
            &InteractionProps::root(),
            vec![],
        )
        .await?;

    // Deleting sole verified WebAuthn key is refused by last-second-factor guard.
    let del_sole = h
        .service
        .delete_by(
            webauthn_tbl,
            DeleteBy::by_id(sec_key_id, alice_props.clone()),
        )
        .await;
    assert!(matches!(
        del_sole,
        Err(DbError::BadData(msg)) if msg.contains("last verified two-factor")
    ));

    // Add a verified UserTotpAuth method -> deleting the WebAuthn key now succeeds!
    let totp = h
        .service
        .create(
            totp_tbl,
            row(json!({ "name": "Backup TOTP" })),
            &alice_props,
            vec![],
        )
        .await?
        .record;
    let totp_id = Uuid::parse_str(
        totp.get("_id")
            .and_then(Value::as_str)
            .ok_or("missing totp _id")?,
    )?;
    h.service
        .update_by(
            totp_tbl,
            UpdateBy::by_id(
                totp_id,
                row(json!({ "isVerified": true })),
                InteractionProps::root(),
            ),
        )
        .await?;

    assert_eq!(
        h.service
            .delete_by(webauthn_tbl, DeleteBy::by_id(sec_key_id, alice_props))
            .await?,
        1
    );

    Ok(())
}

// ---------------------------------------------------------------------------
// 2. DashboardHooks
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_dashboard_made_from_a_template_has_the_template_s_widgets() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool, true).await?;
    let tbl = table("Dashboard")?;
    let props = owner_props(h.user_id, h.project_id, Some(PlanType::Growth));
    let create = async |name: &str, template: &str| -> Result<Map<String, Value>, DbError> {
        let mut create_by = CreateBy::new(
            row(json!({ "projectId": h.project_id.to_string(), "name": name })),
            props.clone(),
        );
        create_by.misc_data_props = row(json!({ "dashboardTemplateType": template }));
        let made = h.service.create_with(tbl, create_by).await?.record;
        Ok(made
            .get("dashboardViewConfig")
            .map(unwrap_dashboard_view_config)
            .unwrap_or_default())
    };

    let kubernetes = create("Kubernetes Dashboard", "Kubernetes").await?;
    let widgets = dashboard_component_entries(&kubernetes);
    assert!(widgets.len() > 10, "{} widgets", widgets.len());
    assert_eq!(widgets[0]["componentType"], "Text");
    assert_eq!(widgets[0]["arguments"]["text"], "Kubernetes Dashboard");
    let ids_of = |widgets: &[Value]| -> Vec<Uuid> {
        widgets
            .iter()
            .filter_map(|widget| dashboard_component_id(&widget["componentId"]))
            .filter_map(|id| Uuid::parse_str(&id).ok())
            .collect()
    };
    let ids = ids_of(&widgets);
    assert_eq!(ids.len(), widgets.len(), "each widget has an id");
    let of_the_next = ids_of(&dashboard_component_entries(
        &create("Kubernetes Dashboard 2", "Kubernetes").await?,
    ));
    assert_eq!(of_the_next.len(), ids.len());
    assert!(
        of_the_next.iter().all(|id| !ids.contains(id)),
        "no two dashboards share a widget's id"
    );

    // A widget that reads the variable of its dashboard names it by the variable's id.
    let slo = create("SLO Dashboard", "Slo").await?;
    let variable = slo["variables"][0]["id"].clone();
    let read_it = dashboard_component_entries(&slo)
        .iter()
        .filter(|widget| widget["arguments"]["serviceLevelObjectiveVariableId"] == variable)
        .count();
    assert!(read_it > 0, "{slo:?}");

    for no_template in ["Blank", "Made up"] {
        let empty = create(no_template, no_template).await?;
        assert_eq!(empty["components"], json!([]), "{no_template}");
    }
    Ok(())
}

#[tokio::test]
async fn a_dashboard_is_refused_an_order_that_its_widget_does_not_have() -> TestResult {
    const REFUSAL: &str = "dashboardViewConfig.components[1].arguments.sort must be one of name:asc, name:desc, namespace:asc, namespace:desc, phase:asc, phase:desc, cluster:asc or cluster:desc, or left out for the widget's own order (namespace:asc).";
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool, true).await?;
    let tbl = table("Dashboard")?;
    let props = owner_props(h.user_id, h.project_id, Some(PlanType::Growth));
    let sorted_by = |sort: &str| {
        json!({
            "components": [
                { "componentType": "Text", "arguments": { "text": "Pods" } },
                { "componentType": "KubernetesPodList", "arguments": { "sort": sort } },
            ],
        })
    };
    let create = async |layout: Value| {
        let dashboard = row(json!({
            "projectId": h.project_id.to_string(),
            "name": "Pods",
            "dashboardViewConfig": layout,
        }));
        h.service.create(tbl, dashboard, &props, vec![]).await
    };

    // A pod has a phase, not a status.
    assert_eq!(
        create(sorted_by("status:desc")).await.err(),
        Some(DbError::BadData(REFUSAL.to_string()))
    );
    let made = create(sorted_by("phase:desc")).await?.record;
    assert_eq!(
        made.get("dashboardViewConfig"),
        Some(&sorted_by("phase:desc"))
    );

    let id = Uuid::parse_str(made.get("_id").and_then(Value::as_str).ok_or("no id")?)?;
    let update = async |layout: Value| {
        let changed = row(json!({ "dashboardViewConfig": layout }));
        let update = UpdateBy::by_id(id, changed, props.clone());
        h.service.update_by(tbl, update).await
    };
    assert_eq!(
        update(sorted_by("status:desc")).await.err(),
        Some(DbError::BadData(REFUSAL.to_string()))
    );
    update(sorted_by("name:desc")).await?;
    Ok(())
}

#[tokio::test]
async fn dashboard_defaults_envelope_preservation_validation_and_free_plan_limit() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool, true).await?;
    let tbl = table("Dashboard")?;
    let growth_props = owner_props(h.user_id, h.project_id, Some(PlanType::Growth));
    let free_props = owner_props(h.user_id, h.other_project_id, Some(PlanType::Free));

    // 1. Creating a dashboard without dashboardViewConfig or theme stamps both defaults.
    let blank = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Blank Board",
            })),
            &growth_props,
            vec![],
        )
        .await?
        .record;
    assert_eq!(blank.get("theme"), Some(&json!("System")));
    assert_eq!(
        blank.get("dashboardViewConfig"),
        Some(&json!({
            "_type": "DashboardViewConfig",
            "components": [],
            "heightInDashboardUnits": 60,
        }))
    );

    // 2. Creating with an empty envelope replaces it with the default empty config.
    let empty_env_board = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Empty Envelope Board",
                "dashboardViewConfig": {
                    "_type": "DashboardViewConfig",
                    "value": { "components": [] },
                },
            })),
            &growth_props,
            vec![],
        )
        .await?
        .record;
    assert_eq!(
        empty_env_board.get("dashboardViewConfig"),
        Some(&json!({
            "_type": "DashboardViewConfig",
            "components": [],
            "heightInDashboardUnits": 60,
        }))
    );

    // 3. Creating with a NON-EMPTY { _type, value } envelope preserves it completely untouched!
    let envelope = json!({
        "_type": "DashboardViewConfig",
        "value": {
            "components": [
                {
                    "componentId": Uuid::new_v4().to_string(),
                    "componentType": "Text",
                    "widthInDashboardUnits": 6,
                    "heightInDashboardUnits": 2,
                    "topInDashboardUnits": 0,
                    "leftInDashboardUnits": 0,
                    "arguments": { "text": "Written through API" },
                }
            ]
        }
    });
    let preserved = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Envelope Board",
                "dashboardViewConfig": envelope.clone(),
            })),
            &growth_props,
            vec![],
        )
        .await?
        .record;
    assert_eq!(preserved.get("dashboardViewConfig"), Some(&envelope));

    // 3b. Creating with a JSON-string encoded non-empty envelope also preserves it untouched!
    let encoded_envelope = Value::String(serde_json::to_string(&envelope)?);
    let preserved_str = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Encoded Envelope Board",
                "dashboardViewConfig": encoded_envelope.clone(),
            })),
            &growth_props,
            vec![],
        )
        .await?
        .record;
    assert_eq!(
        preserved_str.get("dashboardViewConfig"),
        Some(&encoded_envelope)
    );

    // 4. Updating a dashboard with a non-empty envelope also preserves it untouched.
    let blank_id = Uuid::parse_str(
        blank
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing blank dashboard _id")?,
    )?;
    h.service
        .update_by(
            tbl,
            UpdateBy::by_id(
                blank_id,
                row(json!({ "dashboardViewConfig": envelope.clone() })),
                growth_props.clone(),
            ),
        )
        .await?;
    let reloaded = h
        .service
        .find_one_by_id(
            tbl,
            blank_id,
            Some(&row(json!({ "_id": true, "dashboardViewConfig": true }))),
            &growth_props,
        )
        .await?
        .ok_or("missing reloaded dashboard")?;
    assert_eq!(reloaded.get("dashboardViewConfig"), Some(&envelope));

    // 5. Invalid theme, timeRange, and refreshInterval are refused on create and update.
    let bad_theme = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Bad Theme",
                "theme": "Neon",
            })),
            &growth_props,
            vec![],
        )
        .await;
    assert_eq!(
        bad_theme.err(),
        Some(DbError::BadData(DASHBOARD_THEME_PROBLEM.to_string()))
    );

    let bad_range = h
        .service
        .update_by(
            tbl,
            UpdateBy::by_id(
                blank_id,
                row(json!({
                    "dashboardViewConfig": {
                        "_type": "DashboardViewConfig",
                        "value": { "timeRange": "Custom", "components": [] },
                    }
                })),
                growth_props.clone(),
            ),
        )
        .await;
    assert_eq!(
        bad_range.err(),
        Some(DbError::BadData(DASHBOARD_TIME_RANGE_PROBLEM.to_string()))
    );

    let bad_refresh = h
        .service
        .update_by(
            tbl,
            UpdateBy::by_id(
                blank_id,
                row(json!({
                    "dashboardViewConfig": {
                        "_type": "DashboardViewConfig",
                        "components": [],
                        "refreshInterval": "2m",
                    }
                })),
                growth_props,
            ),
        )
        .await;
    assert_eq!(
        bad_refresh.err(),
        Some(DbError::BadData(DASHBOARD_AUTO_REFRESH_PROBLEM.to_string()))
    );

    // 6. Free plan allows at most 1 dashboard when billing is enabled.
    let mut free_owner = free_props;
    // Ensure Alice is an owner of other_project_id in tenant perms (already set by owner_props).
    let _first_free = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.other_project_id.to_string(),
                "name": "Free Board 1",
            })),
            &free_owner,
            vec![],
        )
        .await?;
    let second_free = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.other_project_id.to_string(),
                "name": "Free Board 2",
            })),
            &free_owner,
            vec![],
        )
        .await;
    assert_eq!(
        second_free.err(),
        Some(DbError::BadData(
            FREE_PLAN_DASHBOARD_LIMIT_MESSAGE.to_string()
        ))
    );

    // Upgrading plan to Growth allows a 2nd dashboard.
    free_owner.current_plan = Some(PlanType::Growth);
    let _second_growth = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.other_project_id.to_string(),
                "name": "Growth Board 2",
            })),
            &free_owner,
            vec![],
        )
        .await?;

    Ok(())
}

// ---------------------------------------------------------------------------
// 3. FormHooks
// ---------------------------------------------------------------------------

#[tokio::test]
async fn form_share_key_minting_defaults_validation_and_branding_images() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool, false).await?;
    let tbl = table("Form")?;
    let props = owner_props(h.user_id, h.project_id, None);
    let client_share_key = "11111111-1111-4111-8111-111111111111";

    // 1. Create with client-supplied shareKey & omitted targetType/fields:
    //    mints a fresh server UUIDv4 shareKey, defaults targetType="Incident" and default fields.
    let created = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Customer Problem Report",
                "shareKey": client_share_key,
            })),
            &props,
            vec![],
        )
        .await?
        .record;
    let form_id = Uuid::parse_str(
        created
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing form _id")?,
    )?;
    let minted_key = created
        .get("shareKey")
        .and_then(Value::as_str)
        .ok_or("missing minted shareKey")?;
    assert!(Uuid::parse_str(minted_key).is_ok());
    assert_ne!(minted_key, client_share_key);
    assert_eq!(created.get("targetType"), Some(&json!("Incident")));
    let default_fields = created
        .get("fields")
        .and_then(Value::as_array)
        .ok_or("missing default fields")?;
    assert_eq!(default_fields.len(), 4);

    // Root create ALSO replaces caller-supplied shareKey!
    let root_created = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Root Form",
                "shareKey": client_share_key,
            })),
            &InteractionProps::root(),
            vec![],
        )
        .await?
        .record;
    let root_key = root_created
        .get("shareKey")
        .and_then(Value::as_str)
        .ok_or("missing root shareKey")?;
    assert!(Uuid::parse_str(root_key).is_ok());
    assert_ne!(root_key, client_share_key);

    // 2. Duplicate targetField ("title") is refused with BadData (Forms.spec.ts:1040-1058).
    let dup_title = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Two Titles",
                "targetType": "Incident",
                "fields": [
                    {
                        "id": "title_1",
                        "source": "TargetField",
                        "targetField": "title",
                        "label": "Title",
                        "isRequired": true,
                    },
                    {
                        "id": "again",
                        "source": "TargetField",
                        "targetField": "title",
                        "label": "Title",
                        "isRequired": true,
                    }
                ],
            })),
            &props,
            vec![],
        )
        .await;
    assert!(matches!(
        dup_title,
        Err(DbError::BadData(msg)) if msg.contains("asks for a field another question already asks")
    ));

    // 3. Invalid targetType is refused.
    let bad_target = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Bad Target",
                "targetType": "UnknownKind",
            })),
            &props,
            vec![],
        )
        .await;
    assert_eq!(
        bad_target.err(),
        Some(DbError::BadData(FORM_TARGET_TYPE_MESSAGE.to_string()))
    );

    // 4. Update shareKey validates UUID format; valid UUID succeeds.
    let no_uuid = "Invalid ID for \"shareKey\" in the data: \"not-a-uuid\". An ID is a UUID, such as \"550e8400-e29b-41d4-a716-446655440000\".";
    for (share_key, refusal) in [
        (json!("not-a-uuid"), no_uuid),
        (json!(""), FORM_SHARE_KEY_MESSAGE),
        (Value::Null, FORM_SHARE_KEY_MESSAGE),
    ] {
        let bad_key_upd = h
            .service
            .update_by(
                tbl,
                UpdateBy::by_id(
                    form_id,
                    row(json!({ "shareKey": share_key })),
                    props.clone(),
                ),
            )
            .await;
        assert_eq!(
            bad_key_upd.err(),
            Some(DbError::BadData(refusal.to_string()))
        );
    }
    let new_share_key = Uuid::new_v4().to_string();
    assert_eq!(
        h.service
            .update_by(
                tbl,
                UpdateBy::by_id(
                    form_id,
                    row(json!({ "shareKey": new_share_key.clone() })),
                    props.clone(),
                ),
            )
            .await?,
        1
    );

    // 5. Branding image validation: valid same-project PNG passes, other-project / wrong-type refused.
    let good_logo_id = Uuid::new_v4();
    let foreign_logo_id = Uuid::new_v4();
    let bad_mime_logo_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO \"File\" (_id, version, \"projectId\", name, slug, file, \"fileType\", \"isPublic\") \
         VALUES ($1, 1, $2, 'logo.png', $3, $4, 'image/png', false)",
    )
    .bind(good_logo_id)
    .bind(h.project_id)
    .bind(format!("logo-{}", good_logo_id.simple()))
    .bind([137u8, 80, 78, 71].as_slice())
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO \"File\" (_id, version, \"projectId\", name, slug, file, \"fileType\", \"isPublic\") \
         VALUES ($1, 1, $2, 'foreign.png', $3, $4, 'image/png', false)",
    )
    .bind(foreign_logo_id)
    .bind(h.other_project_id)
    .bind(format!("foreign-{}", foreign_logo_id.simple()))
    .bind([137u8, 80, 78, 71].as_slice())
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO \"File\" (_id, version, \"projectId\", name, slug, file, \"fileType\", \"isPublic\") \
         VALUES ($1, 1, $2, 'doc.pdf', $3, $4, 'application/pdf', false)",
    )
    .bind(bad_mime_logo_id)
    .bind(h.project_id)
    .bind(format!("pdf-{}", bad_mime_logo_id.simple()))
    .bind(b"%PDF-1.4".as_slice())
    .execute(&pool)
    .await?;

    assert!(matches!(
        h.service
            .update_by(
                tbl,
                UpdateBy::by_id(
                    form_id,
                    row(json!({ "logoFileId": foreign_logo_id.to_string() })),
                    props.clone(),
                ),
            )
            .await,
        Err(DbError::BadData(msg)) if msg.contains("could not be found")
    ));
    assert!(matches!(
        h.service
            .update_by(
                tbl,
                UpdateBy::by_id(
                    form_id,
                    row(json!({ "logoFileId": bad_mime_logo_id.to_string() })),
                    props.clone(),
                ),
            )
            .await,
        Err(DbError::BadData(msg)) if msg.contains("PNG, JPEG, GIF, WebP or SVG")
    ));
    assert_eq!(
        h.service
            .update_by(
                tbl,
                UpdateBy::by_id(
                    form_id,
                    row(json!({ "logoFileId": good_logo_id.to_string() })),
                    props,
                ),
            )
            .await?,
        1
    );

    Ok(())
}

// ---------------------------------------------------------------------------
// 4. RunbookHooks
// ---------------------------------------------------------------------------

#[tokio::test]
async fn runbook_schedule_validation_planning_clearing_and_webhook_secret_key() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool, false).await?;
    let tbl = table("Runbook")?;
    let props = owner_props(h.user_id, h.project_id, None);
    let root = InteractionProps::root();

    // 1. Creating with isScheduleEnabled=true and no cron is refused.
    let no_cron = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "No Cron",
                "isScheduleEnabled": true,
            })),
            &props,
            vec![],
        )
        .await;
    assert_eq!(
        no_cron.err(),
        Some(DbError::BadData(
            RUNBOOK_SCHEDULE_NEEDS_CRON_MESSAGE.to_string()
        ))
    );

    // 2. Invalid cron (6 fields / Feb 31), invalid timezone, invalid overlap policy refused.
    assert!(matches!(
        h.service
            .create(
                tbl,
                row(json!({
                    "projectId": h.project_id.to_string(),
                    "name": "Six Field Cron",
                    "scheduleCron": "0 * * * * *",
                })),
                &props,
                vec![],
            )
            .await,
        Err(DbError::BadData(_))
    ));
    assert!(matches!(
        h.service
            .create(
                tbl,
                row(json!({
                    "projectId": h.project_id.to_string(),
                    "name": "Impossible Cron",
                    "scheduleCron": "0 0 31 2 *",
                })),
                &props,
                vec![],
            )
            .await,
        Err(DbError::BadData(_))
    ));
    assert!(matches!(
        h.service
            .create(
                tbl,
                row(json!({
                    "projectId": h.project_id.to_string(),
                    "name": "Bad TZ",
                    "scheduleTimezone": "Mars/Olympus",
                })),
                &props,
                vec![],
            )
            .await,
        Err(DbError::BadData(_))
    ));
    assert!(matches!(
        h.service
            .create(
                tbl,
                row(json!({
                    "projectId": h.project_id.to_string(),
                    "name": "Bad Overlap",
                    "scheduleOverlapPolicy": "Parallel",
                })),
                &props,
                vec![],
            )
            .await,
        Err(DbError::BadData(_))
    ));

    // 3. Create with isScheduleEnabled=true, messy spacing, and omitted timezone:
    //    normalizes cron, defaults timezone to UTC, and plans scheduleNextRunAt!
    let created = h
        .service
        .create(
            tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Scheduled Runbook",
                "isEnabled": true,
                "isScheduleEnabled": true,
                "scheduleCron": "  */5   * * * * ",
                "scheduleOverlapPolicy": "RunAfter",
                "scheduleMissedRunPolicy": "RunOnce",
            })),
            &props,
            vec![],
        )
        .await?
        .record;
    let runbook_id = Uuid::parse_str(
        created
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing runbook _id")?,
    )?;
    assert_eq!(created.get("scheduleCron"), Some(&json!("*/5 * * * *")));
    assert_eq!(created.get("scheduleTimezone"), Some(&json!("UTC")));

    let planned_first: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "scheduleNextRunAt" FROM "Runbook" WHERE "_id" = $1"#)
            .bind(runbook_id)
            .fetch_one(&pool)
            .await?;
    let planned_first = planned_first.ok_or("scheduleNextRunAt should be planned on create")?;
    assert!(planned_first > Utc::now() - chrono::Duration::seconds(5));

    // Seed a queued run, then change scheduleCron -> clears scheduleQueuedRunAt and replans!
    sqlx::query(
        r#"UPDATE "Runbook" SET "scheduleQueuedRunAt" = NOW(), "scheduleNextRunAt" = NOW() + interval '30 days' WHERE "_id" = $1"#,
    )
    .bind(runbook_id)
    .execute(&pool)
    .await?;

    h.service
        .update_by(
            tbl,
            UpdateBy::by_id(
                runbook_id,
                row(json!({
                    "scheduleCron": "* * * * *",
                    "scheduleTimezone": "America/New_York",
                })),
                props.clone(),
            ),
        )
        .await?;

    let (replanned, queued): (Option<DateTime<Utc>>, Option<DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "scheduleNextRunAt", "scheduleQueuedRunAt" FROM "Runbook" WHERE "_id" = $1"#,
    )
    .bind(runbook_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        queued, None,
        "scheduleQueuedRunAt must be cleared on timing change"
    );
    let replanned = replanned.ok_or("scheduleNextRunAt should be replanned after cron update")?;
    assert!(replanned <= Utc::now() + chrono::Duration::minutes(2));

    // 4. Pausing the schedule clears scheduleNextRunAt and leaves it NULL.
    h.service
        .update_by(
            tbl,
            UpdateBy::by_id(
                runbook_id,
                row(json!({ "isScheduleEnabled": false })),
                props.clone(),
            ),
        )
        .await?;
    let paused_next: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "scheduleNextRunAt" FROM "Runbook" WHERE "_id" = $1"#)
            .bind(runbook_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(paused_next, None);

    // 5. Turning webhook on auto-generates an encrypted 43-char base64url webhookSecretKey.
    h.service
        .update_by(
            tbl,
            UpdateBy::by_id(
                runbook_id,
                row(json!({ "isWebhookEnabled": true })),
                props.clone(),
            ),
        )
        .await?;

    // Raw DB column is encrypted with ENCRYPTED_VALUE_PREFIX.
    let raw_secret: Option<String> =
        sqlx::query_scalar(r#"SELECT "webhookSecretKey" FROM "Runbook" WHERE "_id" = $1"#)
            .bind(runbook_id)
            .fetch_one(&pool)
            .await?;
    let raw_secret = raw_secret.ok_or("webhookSecretKey should be persisted")?;
    assert!(raw_secret.starts_with(ENCRYPTED_VALUE_PREFIX));

    // Root read through PgService decrypts it to a valid 43-char base64url key.
    let select_secret = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("webhookSecretKey".to_string(), Value::Bool(true)),
    ]);
    let decrypted_row = h
        .service
        .find_one_by_id(tbl, runbook_id, Some(&select_secret), &root)
        .await?
        .ok_or("missing runbook row")?;
    let key_v1 = decrypted_row
        .get("webhookSecretKey")
        .and_then(Value::as_str)
        .ok_or("missing decrypted webhookSecretKey")?
        .to_string();
    assert!(is_webhook_secret_key_shape(&key_v1));

    // Turning webhook off and back on preserves the exact same webhookSecretKey!
    h.service
        .update_by(
            tbl,
            UpdateBy::by_id(
                runbook_id,
                row(json!({ "isWebhookEnabled": false })),
                props.clone(),
            ),
        )
        .await?;
    h.service
        .update_by(
            tbl,
            UpdateBy::by_id(runbook_id, row(json!({ "isWebhookEnabled": true })), props),
        )
        .await?;
    let decrypted_again = h
        .service
        .find_one_by_id(tbl, runbook_id, Some(&select_secret), &root)
        .await?
        .ok_or("missing runbook row on second read")?;
    assert_eq!(
        decrypted_again
            .get("webhookSecretKey")
            .and_then(Value::as_str),
        Some(key_v1.as_str())
    );

    Ok(())
}

/// Delegates to `SqlxPgExecutor` while omitting `primary_pool()` so `FormHooks::new(None)`
/// and `RunbookHooks::new(None)` exercise their `PgService` fallback paths on live Postgres.
struct NoPoolExecutor(SqlxPgExecutor);

#[async_trait]
impl PgExecutor for NoPoolExecutor {
    async fn find(&self, req: &FindExecRequest) -> Result<Vec<PgRow>, DbError> {
        self.0.find(req).await
    }

    async fn count(&self, req: &CountExecRequest) -> Result<u64, DbError> {
        self.0.count(req).await
    }

    async fn count_by_group(
        &self,
        req: &CountByGroupExecRequest,
    ) -> Result<CountByGroupResult, DbError> {
        self.0.count_by_group(req).await
    }

    async fn insert(&self, req: &InsertExecRequest) -> Result<InsertExecResult, DbError> {
        self.0.insert(req).await
    }

    async fn update(&self, req: &UpdateExecRequest) -> Result<u64, DbError> {
        self.0.update(req).await
    }

    async fn delete(&self, req: &DeleteExecRequest) -> Result<DeleteExecResult, DbError> {
        self.0.delete(req).await
    }

    async fn lock_list<'a>(
        &'a self,
        req: &LockListExecRequest,
    ) -> Result<Box<dyn LockedList + 'a>, DbError> {
        self.0.lock_list(req).await
    }

    async fn read_m2m_pairs(
        &self,
        join_table: &str,
        src_col: &str,
        dst_col: &str,
        src_ids: &[Uuid],
    ) -> Result<Vec<(Uuid, Uuid)>, DbError> {
        self.0
            .read_m2m_pairs(join_table, src_col, dst_col, src_ids)
            .await
    }

    async fn read_owners(
        &self,
        owner_user_table: &str,
        owner_team_table: &str,
        fk_col: &str,
        record_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, (Vec<Uuid>, Vec<Uuid>)>, DbError> {
        self.0
            .read_owners(owner_user_table, owner_team_table, fk_col, record_ids)
            .await
    }
}

#[tokio::test]
async fn form_and_runbook_validation_permissions_cron_and_no_pool_fallback_paths() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool, false).await?;
    let form_tbl = table("Form")?;
    let runbook_tbl = table("Runbook")?;
    let props = owner_props(h.user_id, h.project_id, None);

    // 1. FormTargetType & Debug impls + default fields across all 3 targets.
    assert!(format!("{:?}", FormHooks::new(None)).contains("FormHooks"));
    assert!(format!("{:?}", RunbookHooks::new(None)).contains("RunbookHooks"));
    for (name, expected) in [
        ("Incident", FormTargetType::Incident),
        ("Alert", FormTargetType::Alert),
        ("ScheduledMaintenance", FormTargetType::ScheduledMaintenance),
    ] {
        assert_eq!(FormTargetType::parse(name), Some(expected));
        assert_eq!(expected.as_str(), name);
        assert!(get_default_form_fields(expected).is_array());
    }
    assert_eq!(FormTargetType::parse("Other"), None);

    // 2. Permission refusals when user can create Form but NOT Incident / Alert / Maintenance.
    let mut limited_props =
        InteractionProps::for_user(h.user_id.to_string(), Some(h.project_id.to_string()));
    limited_props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![h.project_id.to_string()],
        global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
    });
    limited_props.user_tenant_access_permission.insert(
        h.project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("CreateForm"),
                UserPermission::allow("ReadForm"),
                UserPermission::allow("EditForm"),
            ],
            is_sso_sign_in_awaited: false,
        },
    );
    for (target, expected_prefix) in [
        ("Incident", "create incidents"),
        ("Alert", "create alerts"),
        ("ScheduledMaintenance", "create maintenance events"),
    ] {
        let res = h
            .service
            .create(
                form_tbl,
                row(json!({
                    "projectId": h.project_id.to_string(),
                    "name": format!("Denied {target}"),
                    "targetType": target,
                })),
                &limited_props,
                vec![],
            )
            .await;
        assert!(
            matches!(res, Err(DbError::NotAuthorized(ref msg)) if msg.contains(expected_prefix)),
            "expected NotAuthorized containing {expected_prefix}, got {res:?}"
        );
    }

    // 3. validate_form_fields / target_settings / templates / ip_allowlist edge cases.
    assert!(validate_form_fields(&Value::Null, FormTargetType::Incident).is_none());
    let conditional_only = validate_form_fields(
        &json!([
            {
                "id": "q1",
                "source": "Question",
                "type": "Text",
                "label": "Gate"
            },
            {
                "id": "f1",
                "source": "TargetField",
                "targetField": "startsAt",
                "label": "Starts At",
                "isRequired": true,
                "visibleWhen": { "fieldId": "q1", "operator": "is-not-empty" }
            },
            {
                "id": "f2",
                "source": "TargetField",
                "targetField": "endsAt",
                "label": "Ends At",
                "isRequired": true
            }
        ]),
        FormTargetType::ScheduledMaintenance,
    )
    .ok_or("expected conditional problem")?;
    assert!(
        conditional_only.contains("cannot be conditional"),
        "got: {conditional_only}"
    );
    let field_err = validate_form_fields(
        &json!([
            {
                "id": "f1",
                "source": "TargetField",
                "targetField": "title",
                "label": "Title",
                "isRequired": true,
                "allowedOptionIds": "bad"
            },
            {
                "id": "f2",
                "source": "TargetField",
                "targetField": "incidentSeverityId",
                "label": "Severity",
                "isRequired": true,
                "allowedOptionIds": (0..101).map(|_| Uuid::new_v4().to_string()).collect::<Vec<_>>()
            },
            {
                "id": "f3",
                "source": "TargetField",
                "targetField": "monitors",
                "label": "Monitors",
                "allowedOptionIds": ["not-a-uuid"]
            },
            {
                "id": "f4",
                "source": "TargetField",
                "targetField": "labels",
                "label": "Labels",
                "allowedOptionIds": []
            },
            {
                "id": "f5",
                "source": "Question",
                "type": "Dropdown",
                "dropdownOptions": Value::Null,
            }
        ]),
        FormTargetType::Incident,
    )
    .ok_or("expected field validation problems")?;
    assert!(
        field_err.contains("more than 100 options"),
        "got: {field_err}"
    );
    assert!(field_err.contains("must be an id"), "got: {field_err}");
    assert!(
        field_err.contains("choose which labels"),
        "got: {field_err}"
    );
    assert!(field_err.contains("needs a label"), "got: {field_err}");

    assert!(validate_form_target_settings(&Value::Null, FormTargetType::Incident).is_none());
    let bad_inc_settings = validate_form_target_settings(
        &json!({
            "defaultTitle": 42,
            "monitorIds": "not-an-array",
            "showOnStatusPages": "yes",
            "webhookUrl": "ftp://hooks.example.test/x",
            "triggerWorkflowId": Value::Null,
        }),
        FormTargetType::ScheduledMaintenance,
    )
    .ok_or("expected target settings problems")?;
    assert!(bad_inc_settings.contains("must be text"));
    assert!(bad_inc_settings.contains("list of ids"));
    assert!(bad_inc_settings.contains("true or false"));
    assert!(bad_inc_settings.contains("http:// or https://"));

    let long_maint_title = validate_form_target_settings(
        &json!({ "defaultTitle": "x".repeat(120) }),
        FormTargetType::ScheduledMaintenance,
    )
    .ok_or("expected maintenance title max length problem")?;
    assert!(long_maint_title.contains("100 characters"));

    let long_alert_title = validate_form_target_settings(
        &json!({ "defaultTitle": "x".repeat(501) }),
        FormTargetType::Alert,
    )
    .ok_or("expected alert title max length problem")?;
    assert!(long_alert_title.contains("500 characters"));

    assert!(validate_form_templates(&Value::Null).is_none());
    let bad_tpls = validate_form_templates(&json!([
        {
            "id": "t1",
            "isDefault": false,
            "answers": { "q1": "a".repeat(20_005) }
        }
    ]))
    .ok_or("expected template validation problem")?;
    assert!(bad_tpls.contains("needs a name"));
    assert!(validate_form_ip_allowlist(&Value::Null).is_none());

    // 4. FormHooks::new(None) + RunbookHooks::new(None) over NoPoolExecutor:
    //    exercises PgService `find_one_by_id` + `byte_length_of_file_value` + branding limits,
    //    plus `RunbookHooks` `update_one_by_id` fallback!
    let mut fallback_registry = PgHookRegistry::new();
    fallback_registry.register("Form", Arc::new(FormHooks::new(None)))?;
    fallback_registry.register("Runbook", Arc::new(RunbookHooks::new(None)))?;
    let fallback_svc = PgService::new(
        Arc::new(NoPoolExecutor(SqlxPgExecutor::new(pool.clone(), None))),
        PgServiceConfig {
            rbac: RbacEngine::new(),
            hooks: fallback_registry,
            encryption_secret: "form-runbook-fallback-secret".to_string(),
            ..PgServiceConfig::default()
        },
    );

    let favicon_id = Uuid::new_v4();
    let empty_file_id = Uuid::new_v4();
    let huge_favicon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "File" (_id, version, "projectId", name, slug, file, "fileType", "isPublic")
           VALUES ($1, 1, $4, 'icon.ico', $5, $6, 'image/x-icon', false),
                  ($2, 1, $4, 'empty.png', $7, $8, 'image/png', false),
                  ($3, 1, $4, 'huge.png', $9, $10, 'image/png', false)"#,
    )
    .bind(favicon_id)
    .bind(empty_file_id)
    .bind(huge_favicon_id)
    .bind(h.project_id)
    .bind(format!("icon-{}", favicon_id.simple()))
    .bind([0u8, 0, 1, 0, 1, 0].as_slice())
    .bind(format!("empty-{}", empty_file_id.simple()))
    .bind([0u8; 0].as_slice())
    .bind(format!("huge-{}", huge_favicon_id.simple()))
    .bind(vec![1u8; 130 * 1024])
    .execute(&pool)
    .await?;

    // Valid create on ScheduledMaintenance with ObjectID-wrapped favicon + empty logoFileId -> Null.
    let maint_form = fallback_svc
        .create(
            form_tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Maint Intake",
                "targetType": "ScheduledMaintenance",
                "logoFileId": "",
                "faviconFileId": { "_type": "ObjectID", "value": favicon_id.to_string() },
            })),
            &props,
            vec![],
        )
        .await?
        .record;
    let maint_form_id = Uuid::parse_str(
        maint_form
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing maint_form _id")?,
    )?;
    assert!(maint_form.get("logoFileId").is_none_or(Value::is_null));

    // Re-saving same faviconId hits `held == file_id` skip; missing / empty / oversized / non-UUID refused.
    assert_eq!(
        fallback_svc
            .update_by(
                form_tbl,
                UpdateBy::by_id(
                    maint_form_id,
                    row(
                        json!({ "faviconFileId": favicon_id.to_string(), "name": "Maint Intake 2" })
                    ),
                    props.clone(),
                ),
            )
            .await?,
        1
    );
    for bad_fav in [
        empty_file_id.to_string(),
        huge_favicon_id.to_string(),
        Uuid::new_v4().to_string(),
        "not-a-uuid".to_string(),
    ] {
        let res = fallback_svc
            .update_by(
                form_tbl,
                UpdateBy::by_id(
                    maint_form_id,
                    row(json!({ "faviconFileId": bad_fav })),
                    props.clone(),
                ),
            )
            .await;
        assert!(matches!(res, Err(DbError::BadData(_))), "got {res:?}");
    }
    // Non-string targetType on create and update refused.
    assert_eq!(
        fallback_svc
            .create(
                form_tbl,
                row(json!({
                    "projectId": h.project_id.to_string(),
                    "name": "NumTarget",
                    "targetType": 123,
                })),
                &props,
                vec![],
            )
            .await
            .err(),
        Some(DbError::BadData(FORM_TARGET_TYPE_MESSAGE.to_string()))
    );
    assert_eq!(
        fallback_svc
            .update_by(
                form_tbl,
                UpdateBy::by_id(
                    maint_form_id,
                    row(json!({ "targetType": "Bogus" })),
                    props.clone(),
                ),
            )
            .await
            .err(),
        Some(DbError::BadData(FORM_TARGET_TYPE_MESSAGE.to_string()))
    );

    // 5. RunbookHooks fallback `scheduleNextRunAt` update + FiveFieldCron parser error branches.
    let rb = fallback_svc
        .create(
            runbook_tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Fallback Scheduled Runbook",
                "isScheduleEnabled": true,
                "scheduleCron": "15 4 1 * MON",
                "scheduleTimezone": "UTC",
            })),
            &props,
            vec![],
        )
        .await?
        .record;
    assert!(rb.get("_id").is_some());

    // Cron parser edge & error branches (dom+dow union, bad names, non-number, out-of-range, empty term, >2 slashes).
    let dom_dow = FiveFieldCron::parse("0 9 15 * MON").map_err(std::io::Error::other)?;
    let now_dt = DateTime::parse_from_rfc3339("2026-04-01T00:00:00Z")?.with_timezone(&Utc);
    assert!(dom_dow.next_run_in_tz(now_dt, Tz::UTC).is_some());
    for bad_cron in [
        "abc * * * *",
        "99 * * * *",
        "* * * FOOBAR *",
        "1,,2 * * * *",
        "*/2/3 * * * *",
        "*/0 * * * *",
        "10-5 * * * *",
        "1-65 * * * *",
        "* * * * 9",
        "1 2 3",
    ] {
        assert!(
            FiveFieldCron::parse(bad_cron).is_err(),
            "expected cron error for {bad_cron}"
        );
    }
    assert!(validate_and_normalize_cron(&json!(123)).is_err());
    for bad_row in [
        json!({ "scheduleTimezone": "Mars/Olympus" }),
        json!({ "scheduleOverlapPolicy": "Queue" }),
        json!({ "scheduleMissedRunPolicy": "RunAll" }),
    ] {
        let mut trigger_row = row(bad_row);
        assert!(check_trigger_settings(&mut trigger_row).is_err());
    }

    Ok(())
}

#[tokio::test]
async fn audit_batch6_dashboard_runbook_dst_and_form_branding_images() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool, false).await?;
    let root = InteractionProps::root();
    let owner = owner_props(h.user_id, h.project_id, Some(PlanType::Enterprise));

    // 1. dashboard.rs pure config/component helpers
    assert!(unwrap_dashboard_view_config(&json!("   ")).is_empty());
    assert!(unwrap_dashboard_view_config(&json!("{not-json")).is_empty());
    assert!(unwrap_dashboard_view_config(&json!(42)).is_empty());
    assert_eq!(
        unwrap_dashboard_view_config(&json!([{ "componentType": "Text" }]))
            .get("components")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    let wrapped = json!({
        "_type": "DashboardViewConfig",
        "value": serde_json::to_string(&json!({
            "components": {
                "1": { "_type": "DashboardComponent", "value": { "componentType": "Chart", "componentId": { "_type": "ObjectID", "value": "cid-2" } } },
                "0": serde_json::to_string(&json!({ "componentType": "Value", "componentId": 101 }))?
            }
        }))?
    });
    let unwrapped = unwrap_dashboard_view_config(&wrapped);
    let entries = dashboard_component_entries(&unwrapped);
    assert_eq!(entries.len(), 2);
    let ids = dashboard_component_ids(&entries);
    assert_eq!(
        ids,
        vec![Some("101".to_string()), Some("cid-2".to_string())]
    );
    assert_eq!(
        dashboard_component_id(&json!({ "_type": "Other", "value": "x" })),
        None
    );
    assert_eq!(dashboard_component_id(&json!(null)), None);
    let single_comp = unwrap_dashboard_view_config(&json!({
        "components": { "componentType": "Chart", "arguments": "{\"k\":1}" }
    }));
    let single_entries = dashboard_component_entries(&single_comp);
    assert_eq!(single_entries.len(), 1);
    if let Some(obj) = single_entries.first().and_then(Value::as_object) {
        let with_args = with_dashboard_arguments_read(obj);
        assert_eq!(with_args.get("arguments"), Some(&json!({ "k": 1 })));
    }
    assert_eq!(count_dashboard_components(&wrapped), 2);
    assert!(assert_dashboard_write_values(&row(json!({ "theme": "Neon" }))).is_err());
    assert!(assert_dashboard_write_values(&row(
        json!({ "dashboardViewConfig": { "timeRange": "20y" } })
    ))
    .is_err());
    assert!(assert_dashboard_write_values(&row(
        json!({ "dashboardViewConfig": { "refreshInterval": "99s" } })
    ))
    .is_err());
    // Wrong _type envelope is NOT unwrapped.
    let other_env =
        unwrap_dashboard_view_config(&json!({ "_type": "Other", "value": { "components": [] } }));
    assert_eq!(other_env.get("_type"), Some(&json!("Other")));
    // Empty/bad string component entry stays as-is.
    let raw_entries = dashboard_component_entries(&row(json!({
        "components": ["   ", "not-json", 7]
    })));
    assert_eq!(raw_entries.len(), 3);

    // 2. runbook.rs DST spring-forward + fall-back, cron edge errors, holds_step_that_runs
    let berlin: Tz = "Europe/Berlin".parse().map_err(std::io::Error::other)?;
    let before_spring = DateTime::parse_from_rfc3339("2026-03-28T23:00:00Z")?.with_timezone(&Utc);
    let spring_cron = FiveFieldCron::parse("30 2 29 3 *").map_err(std::io::Error::other)?;
    assert!(spring_cron.next_run_in_tz(before_spring, berlin).is_some());
    let before_fall = DateTime::parse_from_rfc3339("2026-10-25T00:00:00Z")?.with_timezone(&Utc);
    let fall_cron = FiveFieldCron::parse("30 * 25 10 *").map_err(std::io::Error::other)?;
    assert!(fall_cron.next_run_in_tz(before_fall, berlin).is_some());
    let jan_cron = FiveFieldCron::parse("0 9 1 jan-mar mon-fri").map_err(std::io::Error::other)?;
    assert!(jan_cron.next_run_in_tz(before_spring, Tz::UTC).is_some());

    for bad in [
        json!("   "),
        json!("* ".repeat(200)),
        json!("0 0 31 2 *"),
        json!("*/abc * * * *"),
        json!("1-2-3 * * * *"),
    ] {
        assert!(validate_and_normalize_cron(&bad).is_err());
    }
    assert!(holds_step_that_runs(Some(
        &json!([{ "stepType": "RunCommand" }])
    )));
    assert!(holds_step_that_runs(Some(&json!("not-array"))));
    assert!(!holds_step_that_runs(None));
    assert!(!holds_step_that_runs(Some(
        &json!([{ "stepType": "Manual" }])
    )));
    assert!(!steps_that_run_refusal("Edit Runbook").is_empty());

    // 3. form.rs branding image checks (logoFileId / faviconFileId):
    // valid PNG, empty 0-byte file, wrong MIME, other project, too large, non-UUID, and NoPool fallback.
    let valid_png_id = Uuid::new_v4();
    let bad_mime_id = Uuid::new_v4();
    let empty_file_id = Uuid::new_v4();
    let other_proj_file_id = Uuid::new_v4();
    for (fid, pid, ftype, bytes) in [
        (
            valid_png_id,
            h.project_id,
            "image/png",
            b"\x89PNG\r\n\x1a\n1234".as_slice(),
        ),
        (bad_mime_id, h.project_id, "text/plain", b"hello".as_slice()),
        (empty_file_id, h.project_id, "image/png", b"".as_slice()),
        (
            other_proj_file_id,
            h.other_project_id,
            "image/png",
            b"\x89PNG1234".as_slice(),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "File" ("_id", "version", "projectId", "file", "name", "fileType", "slug", "isPublic")
               VALUES ($1, 1, $2, $3, 'img.png', $4, $5, true)"#,
        )
        .bind(fid)
        .bind(pid)
        .bind(bytes)
        .bind(ftype)
        .bind(format!("img-{}", fid.simple()))
        .execute(&pool)
        .await?;
    }
    let form_tbl = table("Form")?;
    for bad_logo in [
        bad_mime_id.to_string(),
        empty_file_id.to_string(),
        other_proj_file_id.to_string(),
        "not-a-uuid".to_string(),
        Uuid::new_v4().to_string(),
    ] {
        assert!(h
            .service
            .create(
                form_tbl,
                row(json!({
                    "projectId": h.project_id.to_string(),
                    "name": "Bad Logo Form",
                    "targetType": "Incident",
                    "logoFileId": bad_logo
                })),
                &owner,
                vec![],
            )
            .await
            .is_err());
    }
    let created_form = h
        .service
        .create(
            form_tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Branded Form",
                "targetType": "Incident",
                "logoFileId": valid_png_id.to_string(),
                "faviconFileId": ""
            })),
            &owner,
            vec![],
        )
        .await?
        .record;
    let fid = Uuid::parse_str(
        created_form
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("form id")?,
    )?;
    // Re-updating with the same held logoFileId hits the short-circuit skip branch.
    assert_eq!(
        h.service
            .update_by(
                form_tbl,
                UpdateBy::by_id(
                    fid,
                    row(json!({ "logoFileId": valid_png_id.to_string() })),
                    root.clone(),
                ),
            )
            .await?,
        1
    );

    // NoPoolExecutor FormHooks exercises find_one_by_id File fallback + byte_length_of_file_value.
    let mut no_pool_hooks = PgHookRegistry::new();
    no_pool_hooks.register("Form", Arc::new(FormHooks::new(None)))?;
    let no_pool_svc = PgService::new(
        Arc::new(NoPoolExecutor(SqlxPgExecutor::new(pool.clone(), None))),
        PgServiceConfig {
            hooks: no_pool_hooks,
            ..PgServiceConfig::default()
        },
    );
    let fb_form = no_pool_svc
        .create(
            form_tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "NoPool Branded Form",
                "targetType": "Incident",
                "logoFileId": valid_png_id.to_string()
            })),
            &owner,
            vec![],
        )
        .await?
        .record;
    assert!(fb_form.get("_id").is_some());

    // 4. Form targetSettings update without targetType + ftp:// URL refusal + Runbook steps/cron updates.
    assert!(validate_form_target_settings(
        &json!({ "redirectUrl": "ftp://example.com/done" }),
        FormTargetType::Incident,
    )
    .is_some());
    assert_eq!(
        h.service
            .update_by(
                form_tbl,
                UpdateBy::by_id(
                    fid,
                    row(json!({ "targetSettings": { "defaultTitle": "Updated Form Title" } })),
                    owner.clone(),
                ),
            )
            .await?,
        1
    );
    let rb_tbl = table("Runbook")?;
    let created_rb = h
        .service
        .create(
            rb_tbl,
            row(json!({
                "projectId": h.project_id.to_string(),
                "name": "Scheduled RB",
                "isScheduleEnabled": true,
                "scheduleCron": "0 9 * * *",
                "scheduleTimezone": "UTC",
                "steps": [{ "id": "s1", "stepType": "Manual", "title": "Check" }]
            })),
            &owner,
            vec![],
        )
        .await?
        .record;
    let rbid = Uuid::parse_str(
        created_rb
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("rb id")?,
    )?;
    // Update scheduleCron without sending isScheduleEnabled -> reads stored isScheduleEnabled!
    // Update steps with credential reference -> exercises get_step_credential_ids on stored steps!
    assert_eq!(
        h.service
            .update_by(
                rb_tbl,
                UpdateBy::by_id(
                    rbid,
                    row(json!({
                        "scheduleCron": "30 10 * * 1-5",
                        "steps": [{ "id": "s1", "stepType": "Manual", "title": "Check v2" }]
                    })),
                    owner.clone(),
                ),
            )
            .await?,
        1
    );

    // A type of OneUptime AI's own commands is saved neither with a new runbook nor in this one.
    for step_type in ["Kubectl", "McpProxy", "ResourceCommand"] {
        let steps = json!([{ "id": "s1", "type": step_type, "title": "Restart", "config": {} }]);
        let refused = format!("The step \"Restart\" has the type \"{step_type}\"");
        let new =
            json!({ "projectId": h.project_id.to_string(), "name": step_type, "steps": steps });
        let created = h.service.create(rb_tbl, row(new), &owner, vec![]).await;
        assert!(
            matches!(&created, Err(DbError::BadData(message)) if message.starts_with(&refused)),
            "{step_type}: {:?}",
            created.map(|created| created.record)
        );
        let change = UpdateBy::by_id(rbid, row(json!({ "steps": steps })), owner.clone());
        let updated = h.service.update_by(rb_tbl, change).await;
        assert!(
            matches!(&updated, Err(DbError::BadData(message)) if message.starts_with(&refused)),
            "{step_type}: {updated:?}"
        );
    }

    Ok(())
}

/// Two steps of a runbook never have the same ID (#18622): a save gives a step without one an ID,
/// and says which steps have the same.
#[tokio::test]
async fn a_runbook_is_saved_with_an_id_for_each_step() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = build_harness(&pool, false).await?;
    let runbooks = table("Runbook")?;
    let owner = owner_props(h.user_id, h.project_id, None);
    let manual = |title: &str, id: Value| json!({ "id": id, "type": "Manual", "title": title });
    let runbook = |steps: Value| {
        row(json!({ "projectId": h.project_id.to_string(), "name": "Recover", "steps": steps }))
    };

    let sent = json!([{ "type": "Manual", "title": "Check" }, manual("Confirm", json!("confirm"))]);
    let created = h
        .service
        .create(runbooks, runbook(sent.clone()), &owner, vec![])
        .await?
        .record;
    let id = created.get("_id").and_then(Value::as_str).ok_or("no id")?;
    let id = Uuid::parse_str(id)?;
    let saved = json!([
        manual("Check", json!("step-1")),
        manual("Confirm", json!("confirm"))
    ]);
    let steps = || {
        sqlx::query_scalar::<_, Value>("SELECT steps FROM \"Runbook\" WHERE _id = $1")
            .bind(id)
            .fetch_one(&pool)
    };
    assert_eq!(steps().await?, saved);
    // Whoever sends the same list again, as Terraform does, changes nothing.
    let change = UpdateBy::by_id(id, row(json!({ "steps": sent })), owner.clone());
    assert_eq!(h.service.update_by(runbooks, change).await?, 1);
    assert_eq!(steps().await?, saved);

    let twice = json!([
        manual("Check", json!("a")),
        manual("Confirm", json!("a")),
        manual("Tell", json!("b"))
    ]);
    let refused = "Steps 1 (\"Check\") and 2 (\"Confirm\") of this runbook have the same ID, \"a\". Give each step an ID of its own, or leave the ID out: OneUptime then gives the step one.";
    let refused = Some(DbError::BadData(refused.to_string()));
    let created = h
        .service
        .create(runbooks, runbook(twice.clone()), &owner, vec![])
        .await;
    assert_eq!(created.err(), refused);
    let change = UpdateBy::by_id(id, row(json!({ "steps": twice })), owner);
    assert_eq!(h.service.update_by(runbooks, change).await.err(), refused);
    assert_eq!(steps().await?, saved);
    Ok(())
}
