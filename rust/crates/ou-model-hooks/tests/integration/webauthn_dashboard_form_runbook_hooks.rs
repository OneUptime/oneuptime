//! Live PostgreSQL integration tests for `UserWebAuthnHooks`, `DashboardHooks`, `FormHooks`,
//! and `RunbookHooks`.

use chrono::{DateTime, Utc};
use ou_cache::LocalCacheBackend;
use ou_crypto::ENCRYPTED_VALUE_PREFIX;
use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    PlanType, RbacEngine, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_model_hooks::dashboard::{
    DASHBOARD_AUTO_REFRESH_PROBLEM, DASHBOARD_THEME_PROBLEM, DASHBOARD_TIME_RANGE_PROBLEM,
    FREE_PLAN_DASHBOARD_LIMIT_MESSAGE,
};
use ou_model_hooks::form::{FORM_SHARE_KEY_MESSAGE, FORM_TARGET_TYPE_MESSAGE};
use ou_model_hooks::runbook::{is_webhook_secret_key_shape, RUNBOOK_SCHEDULE_NEEDS_CRON_MESSAGE};
use ou_model_hooks::user_web_authn::WEBAUTHN_ADDED_BY_REGISTRATION_ONLY_MESSAGE;
use ou_model_hooks::{register_model_hooks, HookCache, ModelHookDeps};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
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
    let bad_key_upd = h
        .service
        .update_by(
            tbl,
            UpdateBy::by_id(
                form_id,
                row(json!({ "shareKey": "not-a-uuid" })),
                props.clone(),
            ),
        )
        .await;
    assert_eq!(
        bad_key_upd.err(),
        Some(DbError::BadData(FORM_SHARE_KEY_MESSAGE.to_string()))
    );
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
