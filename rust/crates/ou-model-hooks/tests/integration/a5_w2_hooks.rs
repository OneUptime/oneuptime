//! Live PostgreSQL regression tests for Audit Round 5 W2 (`ou-model-hooks`):
//! covers `A5-T2-01`, `A5-T2-05`, `A5-T2-06`, `A5-T2-10`, `A5-T2-11`, `A5-T2-12`,
//! `A5-T2-13`, `A5-T2-15`, `A5-T2-16`, `A5-T2-20`, `A5-T2-22`, `A5-T5-02`, and `A5-T5-04`.

use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration, TimeZone, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::enterprise_features::{CommunityEditionFeatures, EnterpriseFeatures};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    AuditEmitter, AuditEvent, DeleteBy, InteractionProps, PgHookRegistry, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::backup_setting::compute_next_backup_at;
use ou_model_hooks::cache_generations::format_cache_key;
use ou_model_hooks::resource_defaults::{
    oncall_schedule_calendar_cache_key, ON_DUTY_POLICIES_CACHE_NAMESPACE,
};
use ou_model_hooks::{
    register_model_hooks, AiFirstResponderHandoff, AiFirstResponderHandoffRelay, ModelHookDeps,
    ScheduleRosterRefresher, ScheduleRosterRefresherRelay,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::{Arc, Mutex};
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

#[derive(Debug, Default)]
struct RecordingAuditEmitter {
    events: Mutex<Vec<AuditEvent>>,
}

impl RecordingAuditEmitter {
    fn snapshot(&self) -> Vec<AuditEvent> {
        self.events
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

#[async_trait]
impl AuditEmitter for RecordingAuditEmitter {
    async fn emit_audit(&self, event: AuditEvent) {
        if let Ok(mut guard) = self.events.lock() {
            guard.push(event);
        }
    }
}

#[derive(Debug, Default)]
struct RecordingRosterRefresher {
    calls: Mutex<Vec<(Uuid, Uuid, Vec<Uuid>)>>,
}

impl RecordingRosterRefresher {
    fn snapshot(&self) -> Vec<(Uuid, Uuid, Vec<Uuid>)> {
        self.calls
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

#[async_trait]
impl ScheduleRosterRefresher for RecordingRosterRefresher {
    async fn refresh_schedule(
        &self,
        project_id: Uuid,
        schedule_id: Uuid,
        extra_user_ids: &[Uuid],
    ) {
        if let Ok(mut guard) = self.calls.lock() {
            guard.push((project_id, schedule_id, extra_user_ids.to_vec()));
        }
    }
}

#[derive(Debug, Default)]
struct RecordingAiHandoff {
    calls: Mutex<Vec<(Uuid, Vec<Uuid>, String)>>,
}

impl RecordingAiHandoff {
    fn snapshot(&self) -> Vec<(Uuid, Vec<Uuid>, String)> {
        self.calls
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

#[async_trait]
impl AiFirstResponderHandoff for RecordingAiHandoff {
    async fn hand_off_for_policies(&self, project_id: Uuid, policy_ids: &[Uuid], reason: &str) {
        if let Ok(mut guard) = self.calls.lock() {
            guard.push((project_id, policy_ids.to_vec(), reason.to_string()));
        }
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

fn build_service(
    pool: &PgPool,
    deps: &ModelHookDeps,
    audit: Option<Arc<dyn AuditEmitter>>,
) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, deps)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            audit_emitter: audit,
            ..PgServiceConfig::default()
        },
    ))
}

fn owner_props(user_id: Uuid, project_id: Uuid) -> InteractionProps {
    let pid = project_id.to_string();
    let uid = user_id.to_string();
    let mut props = InteractionProps::for_user(&uid, Some(&pid));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![pid.clone()],
        global_permissions: vec![
            "CurrentUser".to_string(),
            "User".to_string(),
            "CurrentUserShouldCanUpdateUser".to_string(),
        ],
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
    .bind(format!("A5 Project {}", id.simple()))
    .bind(format!("a5-proj-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_user(pool: &PgPool, label: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, false, false, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(label)
    .bind(format!("{label}-{}@example.com", id.simple()))
    .bind(format!("{label}-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_team_member(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    accepted: bool,
) -> TestResult<Uuid> {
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
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .bind(accepted)
    .execute(pool)
    .await?;
    Ok(team_id)
}

/// `A5-T2-01` (#16808): UserNotificationRule validates persisted rule owner on update,
/// covers all 10+ channels & relation keys, validates `notifyAfterMinutes`, `hasAcceptedInvitation`,
/// `isOptOut` coherence, push-only `repeatEveryMinutes`, `pushNotificationLevel`, and emits
/// admin audit events on cross-user mutations.
#[tokio::test]
async fn a5_t2_01_user_notification_rule_anti_hijack_coherence_and_audit() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let audit = Arc::new(RecordingAuditEmitter::default());
    let deps = ModelHookDeps::new().with_postgres(pool.clone());
    let svc = build_service(&pool, &deps, Some(Arc::clone(&audit) as Arc<dyn AuditEmitter>))?;

    let project = seed_project(&pool).await?;
    let admin = seed_user(&pool, "admin").await?;
    let victim = seed_user(&pool, "victim").await?;
    let pending_user = seed_user(&pool, "pending").await?;
    seed_team_member(&pool, project, admin, true).await?;
    seed_team_member(&pool, project, victim, true).await?;
    seed_team_member(&pool, project, pending_user, false).await?;

    let admin_email = Uuid::new_v4();
    let victim_email = Uuid::new_v4();
    let admin_slack = Uuid::new_v4();
    let victim_slack = Uuid::new_v4();
    let victim_webhook = Uuid::new_v4();
    let victim_push = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "verificationCode", "isVerified")
           VALUES ($1, 1, $3, $4, 'admin@example.com', '111111', true),
                  ($2, 1, $3, $5, 'victim@example.com', '222222', true)"#,
    )
    .bind(admin_email)
    .bind(victim_email)
    .bind(project)
    .bind(admin)
    .bind(victim)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserSlack" ("_id", "version", "projectId", "userId", "slackUserId", "isVerified")
           VALUES ($1, 1, $3, $4, 'UADMIN', true),
                  ($2, 1, $3, $5, 'UVICTIM', true)"#,
    )
    .bind(admin_slack)
    .bind(victim_slack)
    .bind(project)
    .bind(admin)
    .bind(victim)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserWebhook" ("_id", "version", "projectId", "userId", "name", "webhookUrl")
           VALUES ($1, 1, $2, $3, 'Victim Hook', 'https://example.com/hook')"#,
    )
    .bind(victim_webhook)
    .bind(project)
    .bind(victim)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserPush" ("_id", "version", "projectId", "userId", "deviceToken", "deviceType", "isVerified")
           VALUES ($1, 1, $2, $3, 'ExponentPushToken[victim]', 'ios', true)"#,
    )
    .bind(victim_push)
    .bind(project)
    .bind(victim)
    .execute(&pool)
    .await?;

    let table = find_table("UserNotificationRule").ok_or("UserNotificationRule")?;
    let admin_props = owner_props(admin, project);
    let victim_props = owner_props(victim, project);

    // 1. Unaccepted team member is rejected.
    let pending_email = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "verificationCode", "isVerified")
           VALUES ($1, 1, $2, $3, 'pending@example.com', '333333', true)"#,
    )
    .bind(pending_email)
    .bind(project)
    .bind(pending_user)
    .execute(&pool)
    .await?;
    assert!(svc
        .create(
            table,
            obj(json!({
                "projectId": project,
                "userId": pending_user,
                "userEmailId": pending_email,
                "ruleType": "When incident is created",
            }))?,
            &admin_props,
            vec![],
        )
        .await
        .is_err());

    // 2. Cross-user Slack channel (both `*Id` and relation spelling) rejected on create.
    for payload in [
        json!({ "projectId": project, "userId": victim, "userSlackId": admin_slack, "ruleType": "When incident is created" }),
        json!({ "projectId": project, "userId": victim, "userSlack": { "_id": admin_slack }, "ruleType": "When incident is created" }),
    ] {
        assert!(svc
            .create(table, obj(payload)?, &admin_props, vec![])
            .await
            .is_err());
    }

    // 3. Coherence & validation guards on create.
    for bad in [
        json!({ "projectId": project, "userId": victim, "userEmailId": victim_email, "notifyAfterMinutes": -1, "ruleType": "When incident is created" }),
        json!({ "projectId": project, "userId": victim, "userEmailId": victim_email, "isOptOut": true, "ruleType": "When incident is created" }),
        json!({ "projectId": project, "userId": victim, "isOptOut": false, "ruleType": "When incident is created" }),
        json!({ "projectId": project, "userId": victim, "userEmailId": victim_email, "repeatEveryMinutes": 5, "ruleType": "When incident is created" }),
        json!({ "projectId": project, "userId": victim, "userPushId": victim_push, "repeatEveryMinutes": 7, "ruleType": "When incident is created" }),
        json!({ "projectId": project, "userId": victim, "userPushId": victim_push, "pushNotificationLevel": "Urgent", "ruleType": "When incident is created" }),
    ] {
        assert!(svc
            .create(table, obj(bad)?, &victim_props, vec![])
            .await
            .is_err());
    }

    // 4. Valid push rule with repeatEveryMinutes + Critical level succeeds for victim (no admin audit).
    let push_rule = svc
        .create(
            table,
            obj(json!({
                "projectId": project,
                "userId": victim,
                "userPushId": victim_push,
                "repeatEveryMinutes": 5,
                "pushNotificationLevel": "Critical",
                "notifyAfterMinutes": 0,
                "ruleType": "When incident is created",
            }))?,
            &victim_props,
            vec![],
        )
        .await?
        .record;
    let push_rule_id = id_of(&push_rule)?;
    assert_eq!(audit.snapshot().len(), 0);

    // 5. Admin creates valid webhook rule for victim -> emits Create audit event.
    let created = svc
        .create(
            table,
            obj(json!({
                "projectId": project,
                "userId": victim,
                "userWebhookId": victim_webhook,
                "notifyAfterMinutes": 5,
                "ruleType": "When incident is created",
            }))?,
            &admin_props,
            vec![],
        )
        .await?
        .record;
    let rule_id = id_of(&created)?;
    assert_eq!(audit.snapshot().len(), 1);

    // 6. CRITICAL anti-hijack on update: admin omits `userId` and tries to attach admin's own
    //    email/slack to victim's rule -> MUST fail against persisted owner (victim)!
    for hijack in [
        json!({ "userEmailId": admin_email, "userWebhookId": null }),
        json!({ "userSlackId": admin_slack, "userWebhookId": null }),
        json!({ "userEmail": { "_id": admin_email }, "userWebhookId": null }),
    ] {
        assert!(svc
            .update_by(table, UpdateBy::by_id(rule_id, obj(hijack)?, admin_props.clone()))
            .await
            .is_err());
    }

    // 7. Merged-row multi-method refusal on update: adding victim's slack without clearing webhook fails.
    assert!(svc
        .update_by(
            table,
            UpdateBy::by_id(
                rule_id,
                obj(json!({ "userSlackId": victim_slack }))?,
                admin_props.clone(),
            ),
        )
        .await
        .is_err());

    // 8. Admin validly switches victim's rule from webhook to victim's slack -> succeeds + emits Update audit.
    svc.update_by(
        table,
        UpdateBy::by_id(
            rule_id,
            obj(json!({ "userWebhookId": null, "userSlackId": victim_slack, "notifyAfterMinutes": 10 }))?,
            admin_props.clone(),
        ),
    )
    .await?;
    assert_eq!(audit.snapshot().len(), 2);

    // 9. Admin deletes victim's rule -> emits Delete audit.
    svc.delete_by(table, DeleteBy::by_id(push_rule_id, admin_props.clone()))
        .await?;
    assert_eq!(audit.snapshot().len(), 3);
    Ok(())
}

/// `A5-T2-05` (#16812): OnCallRuleHooks validates real schema columns across all 4 tables,
/// forbids `"After OneUptime AI"` on episode rules, checks `AlertOnCallRule` owner criteria
/// project membership, and hands off AI holds on disable/change/delete.
#[tokio::test]
async fn a5_t2_05_on_call_rule_hooks_all_four_tables_and_ai_handoff() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let handoff = Arc::new(RecordingAiHandoff::default());
    let handoff_relay = AiFirstResponderHandoffRelay::new();
    handoff_relay.fill(Arc::clone(&handoff) as Arc<dyn AiFirstResponderHandoff>);
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_ai_first_responder_handoff(handoff_relay);
    let svc = build_service(&pool, &deps, None)?;

    let project_a = seed_project(&pool).await?;
    let project_b = seed_project(&pool).await?;
    let user_a = seed_user(&pool, "a5-ocr-a").await?;
    let user_b = seed_user(&pool, "a5-ocr-b").await?;
    seed_team_member(&pool, project_a, user_a, true).await?;
    seed_team_member(&pool, project_b, user_b, true).await?;
    let props_a = owner_props(user_a, project_a);

    // Seed an on-call policy in project A.
    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Primary Policy', $3)"#,
    )
    .bind(policy_id)
    .bind(project_a)
    .bind(format!("primary-{}", policy_id.simple()))
    .execute(&pool)
    .await?;

    // 1. Episode rule tables refuse `whenToPage = "After OneUptime AI"` and invalid working hours.
    for ep_table_name in ["IncidentEpisodeOnCallRule", "AlertEpisodeOnCallRule"] {
        let ep_table = find_table(ep_table_name).ok_or("episode rule table")?;
        assert!(svc
            .create(
                ep_table,
                obj(json!({
                    "projectId": project_a,
                    "name": "No AI for episodes",
                    "whenToPage": "After OneUptime AI",
                    "aiHoldTimeInMinutes": 5,
                }))?,
                &props_a,
                vec![],
            )
            .await
            .is_err());
        assert!(svc
            .create(
                ep_table,
                obj(json!({
                    "projectId": project_a,
                    "name": "Working hours missing tz",
                    "whenToPage": "Working Hours",
                }))?,
                &props_a,
                vec![],
            )
            .await
            .is_err());
    }

    // 2. AlertOnCallRule rejects cross-project `alertOwners` criteria and out-of-range aiHoldTimeInMinutes (>30).
    let alert_rule_tbl = find_table("AlertOnCallRule").ok_or("AlertOnCallRule")?;
    assert!(svc
        .create(
            alert_rule_tbl,
            obj(json!({
                "projectId": project_a,
                "name": "Bad AI Hold",
                "whenToPage": "After OneUptime AI",
                "aiHoldTimeInMinutes": 31,
            }))?,
            &props_a,
            vec![],
        )
        .await
        .is_err());
    assert!(svc
        .create(
            alert_rule_tbl,
            obj(json!({
                "projectId": project_a,
                "name": "Cross-project owner",
                "criteria": {
                    "filters": [{
                        "field": "alertOwners",
                        "operator": "Includes",
                        "value": [user_b.to_string()],
                    }]
                }
            }))?,
            &props_a,
            vec![],
        )
        .await
        .is_err());

    // 3. Valid AI-first AlertOnCallRule with policy -> disabling triggers AI handoff!
    let created = svc
        .create(
            alert_rule_tbl,
            obj(json!({
                "projectId": project_a,
                "name": "AI First Rule",
                "isEnabled": true,
                "whenToPage": "After OneUptime AI",
                "aiHoldTimeInMinutes": 10,
                "onCallDutyPolicies": [{ "_id": policy_id.to_string() }],
                "criteria": {
                    "filters": [{
                        "field": "alertOwners",
                        "operator": "Includes",
                        "value": [user_a.to_string()],
                    }]
                }
            }))?,
            &props_a,
            vec![],
        )
        .await?
        .record;
    let rule_id = id_of(&created)?;

    svc.update_by(
        alert_rule_tbl,
        UpdateBy::by_id(rule_id, obj(json!({ "isEnabled": false }))?, props_a.clone()),
    )
    .await?;
    let calls = handoff.snapshot();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, project_a);
    assert_eq!(calls[0].1, vec![policy_id]);

    // Re-enable and delete -> delete ALSO triggers handoff.
    svc.update_by(
        alert_rule_tbl,
        UpdateBy::by_id(rule_id, obj(json!({ "isEnabled": true }))?, props_a.clone()),
    )
    .await?;
    svc.delete_by(alert_rule_tbl, DeleteBy::by_id(rule_id, props_a.clone()))
        .await?;
    assert_eq!(handoff.snapshot().len(), 2);
    Ok(())
}

/// `A5-T2-06` (#16813): Schedule layer weekly restriction uses `startDay`/`endDay`,
/// delegates to canonical `ScheduleRosterRefresherRelay` without suppressing handoffs,
/// and runs `on_move_in_list_success` on both layers and layer users.
#[tokio::test]
async fn a5_t2_06_schedule_layer_weekly_days_delegation_and_move_in_list() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cache = Arc::new(LocalCacheBackend::new(256));
    let refresher = Arc::new(RecordingRosterRefresher::default());
    let relay = ScheduleRosterRefresherRelay::new();
    relay.fill(Arc::clone(&refresher) as Arc<dyn ScheduleRosterRefresher>);

    let project = seed_project(&pool).await?;
    let user1 = seed_user(&pool, "sched-u1").await?;
    let user2 = seed_user(&pool, "sched-u2").await?;
    seed_team_member(&pool, project, user1, true).await?;
    seed_team_member(&pool, project, user2, true).await?;
    let props = owner_props(user1, project);

    // Part A: With ScheduleRosterRefresherRelay wired -> does NOT pre-overwrite currentUserIdOnRoster,
    // invokes canonical refresher, and runs on_move_in_list_success!
    let deps_with_relay = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_cache(cache.clone())
        .with_schedule_roster_refresher(relay);
    let svc_relay = build_service(&pool, &deps_with_relay, None)?;

    let sched_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug", "shiftConfigVersion")
           VALUES ($1, 1, $2, 'Primary Schedule', $3, 1)"#,
    )
    .bind(sched_id)
    .bind(project)
    .bind(format!("sched-{}", sched_id.simple()))
    .execute(&pool)
    .await?;

    let layer_tbl = find_table("OnCallDutyPolicyScheduleLayer").ok_or("layer")?;
    let layer_user_tbl = find_table("OnCallDutyPolicyScheduleLayerUser").ok_or("layer_user")?;

    let l1 = svc_relay
        .create(
            layer_tbl,
            obj(json!({
                "projectId": project,
                "onCallDutyPolicyScheduleId": sched_id,
                "name": "Layer 1",
                "order": 1,
                "startsAt": (Utc::now() - Duration::days(2)).to_rfc3339(),
                "handOffTime": (Utc::now() - Duration::days(2)).to_rfc3339(),
                "rotation": { "_type": "Recurring", "value": { "intervalType": "Day", "intervalCount": { "_type": "PositiveNumber", "value": 1 } } },
            }))?,
            &props,
            vec![],
        )
        .await?
        .record;
    let l1_id = id_of(&l1)?;
    let l2 = svc_relay
        .create(
            layer_tbl,
            obj(json!({
                "projectId": project,
                "onCallDutyPolicyScheduleId": sched_id,
                "name": "Layer 2",
                "order": 2,
                "startsAt": (Utc::now() - Duration::days(2)).to_rfc3339(),
                "handOffTime": (Utc::now() - Duration::days(2)).to_rfc3339(),
                "rotation": { "_type": "Recurring", "value": { "intervalType": "Day", "intervalCount": { "_type": "PositiveNumber", "value": 1 } } },
            }))?,
            &props,
            vec![],
        )
        .await?
        .record;
    let l2_id = id_of(&l2)?;

    let lu1 = svc_relay
        .create(
            layer_user_tbl,
            obj(json!({
                "projectId": project,
                "onCallDutyPolicyScheduleId": sched_id,
                "onCallDutyPolicyScheduleLayerId": l1_id,
                "userId": user1,
                "order": 1,
            }))?,
            &props,
            vec![],
        )
        .await?
        .record;
    let lu1_id = id_of(&lu1)?;
    let lu2 = svc_relay
        .create(
            layer_user_tbl,
            obj(json!({
                "projectId": project,
                "onCallDutyPolicyScheduleId": sched_id,
                "onCallDutyPolicyScheduleLayerId": l1_id,
                "userId": user2,
                "order": 2,
            }))?,
            &props,
            vec![],
        )
        .await?
        .record;
    let lu2_id = id_of(&lu2)?;

    // Because relay is wired, currentUserIdOnRoster is NOT silently overwritten before canonical teller runs!
    let pre_roster: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "currentUserIdOnRoster" FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(sched_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(pre_roster, None);
    let count_before_moves = refresher.snapshot().len();
    assert!(count_before_moves >= 4);

    // Seed schedule calendar cache and verify `move_in_list` on BOTH layer and layer_user fires hooks & purges cache.
    let sched_cache_key = oncall_schedule_calendar_cache_key(&sched_id.to_string());
    cache
        .set(&sched_cache_key, "stale-ics".to_string(), std::time::Duration::from_secs(60))
        .await?;
    svc_relay
        .move_in_list(layer_tbl, l2_id, l1_id, &props)
        .await?;
    assert_eq!(refresher.snapshot().len(), count_before_moves + 1);
    assert!(cache.get(&sched_cache_key).await?.is_none());

    cache
        .set(&sched_cache_key, "stale-ics-2".to_string(), std::time::Duration::from_secs(60))
        .await?;
    svc_relay
        .move_in_list(layer_user_tbl, lu2_id, lu1_id, &props)
        .await?;
    assert_eq!(refresher.snapshot().len(), count_before_moves + 2);
    assert!(cache.get(&sched_cache_key).await?.is_none());

    // Part B: Fallback inline resolver (no relay) honors `startDay`/`endDay` even when
    // `startTime`/`endTime` timestamps fall on a different weekday!
    let deps_fallback = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_cache(cache.clone());
    let svc_fallback = build_service(&pool, &deps_fallback, None)?;

    let sched2_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug", "shiftConfigVersion")
           VALUES ($1, 1, $2, 'Weekly Restriction Schedule', $3, 1)"#,
    )
    .bind(sched2_id)
    .bind(project)
    .bind(format!("sched2-{}", sched2_id.simple()))
    .execute(&pool)
    .await?;

    let today_name = match Utc::now().weekday() {
        chrono::Weekday::Mon => "Monday",
        chrono::Weekday::Tue => "Tuesday",
        chrono::Weekday::Wed => "Wednesday",
        chrono::Weekday::Thu => "Thursday",
        chrono::Weekday::Fri => "Friday",
        chrono::Weekday::Sat => "Saturday",
        chrono::Weekday::Sun => "Sunday",
    };
    // Pick a timestamp from 2024-01-01 (Monday) or 2024-01-02 (Tuesday) guaranteed != today's weekday.
    let other_day_iso_start = if today_name == "Monday" {
        "2024-01-02T00:00:00.000Z"
    } else {
        "2024-01-01T00:00:00.000Z"
    };
    let other_day_iso_end = if today_name == "Monday" {
        "2024-01-02T23:59:59.000Z"
    } else {
        "2024-01-01T23:59:59.000Z"
    };

    let l_weekly_id = Uuid::new_v4();
    let restriction_json = json!({
        "_type": "RestrictionTimes",
        "value": {
            "restictionType": "Weekly",
            "weeklyRestrictionTimes": [{
                "startDay": today_name,
                "startTime": other_day_iso_start,
                "endDay": today_name,
                "endTime": other_day_iso_end,
            }]
        }
    });
    // Insert a legacy layer row whose startTime/endTime timestamps fall on another weekday
    // than startDay/endDay so we prove the roster resolver reads startDay/endDay!
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" (
               "_id", "version", "projectId", "onCallDutyPolicyScheduleId", "name", "order",
               "startsAt", "handOffTime", "rotation", "restrictionTimes"
           ) VALUES ($1, 1, $2, $3, 'Today Weekly Window', 1, $4, $4, $5, $6)"#,
    )
    .bind(l_weekly_id)
    .bind(project)
    .bind(sched2_id)
    .bind(Utc::now() - Duration::days(2))
    .bind(json!({ "_type": "Recurring", "value": { "intervalType": "Day", "intervalCount": { "_type": "PositiveNumber", "value": 1 } } }))
    .bind(restriction_json)
    .execute(&pool)
    .await?;
    svc_fallback
        .create(
            layer_user_tbl,
            obj(json!({
                "projectId": project,
                "onCallDutyPolicyScheduleId": sched2_id,
                "onCallDutyPolicyScheduleLayerId": l_weekly_id,
                "userId": user1,
                "order": 1,
            }))?,
            &props,
            vec![],
        )
        .await?;

    let row = sqlx::query(
        r#"SELECT "currentUserIdOnRoster", "shiftConfigVersion", "rosterRefreshDueAt"
           FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(sched2_id)
    .fetch_one(&pool)
    .await?;
    let current: Option<Uuid> = row.try_get("currentUserIdOnRoster")?;
    let shift_ver: i32 = row.try_get("shiftConfigVersion")?;
    let due_at: Option<DateTime<Utc>> = row.try_get("rosterRefreshDueAt")?;
    assert_eq!(current, Some(user1), "weekly restriction must honor startDay/endDay");
    assert!(shift_ver > 1);
    assert!(due_at.is_some());

    let gen_key = format_cache_key(ON_DUTY_POLICIES_CACHE_NAMESPACE, &project.to_string());
    assert!(cache.get(&gen_key).await?.is_some());
    Ok(())
}

/// `A5-T2-10` (#16817, hooks half): MonitorProbe create, update (`isEnabled`/`probeId`),
/// and delete refresh `Monitor.{isNoProbeEnabledOnThisMonitor, isAllProbesDisconnectedFromThisMonitor}`.
#[tokio::test]
async fn a5_t2_10_monitor_probe_refreshes_monitor_flags_on_create_update_delete() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cache = Arc::new(LocalCacheBackend::new(64));
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_cache(cache.clone());
    let svc = build_service(&pool, &deps, None)?;

    let project = seed_project(&pool).await?;
    let user = seed_user(&pool, "mp-user").await?;
    seed_team_member(&pool, project, user, true).await?;
    let props = owner_props(user, project);

    let probe_connected = Uuid::new_v4();
    let probe_disconnected = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "connectionStatus", "isGlobalProbe")
           VALUES ($1, 1, $3, 'Connected Probe', $4, 'key-1', '1.0.0', 'Connected', false),
                  ($2, 1, $3, 'Disconnected Probe', $5, 'key-2', '1.0.0', 'Disconnected', false)"#,
    )
    .bind(probe_connected)
    .bind(probe_disconnected)
    .bind(project)
    .bind(format!("p1-{}", probe_connected.simple()))
    .bind(format!("p2-{}", probe_disconnected.simple()))
    .execute(&pool)
    .await?;

    let mon_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES ($1, 1, $2, 'Operational', $3, '#22c55e', 1, true)"#,
    )
    .bind(mon_status_id)
    .bind(project)
    .bind(format!("op-{}", mon_status_id.simple()))
    .execute(&pool)
    .await?;

    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId",
               "isNoProbeEnabledOnThisMonitor", "isAllProbesDisconnectedFromThisMonitor")
           VALUES ($1, 1, $2, 'Ping Mon', $3, 'Ping', $4, true, false)"#,
    )
    .bind(monitor_id)
    .bind(project)
    .bind(format!("mon-{}", monitor_id.simple()))
    .bind(mon_status_id)
    .execute(&pool)
    .await?;

    let mp_tbl = find_table("MonitorProbe").ok_or("MonitorProbe")?;
    let mp = svc
        .create(
            mp_tbl,
            obj(json!({
                "projectId": project,
                "monitorId": monitor_id,
                "probeId": probe_connected,
                "isEnabled": true,
            }))?,
            &props,
            vec![],
        )
        .await?
        .record;
    let mp_id = id_of(&mp)?;

    let flags = || async {
        sqlx::query_as::<_, (bool, bool)>(
            r#"SELECT COALESCE("isNoProbeEnabledOnThisMonitor", false),
                      COALESCE("isAllProbesDisconnectedFromThisMonitor", false)
               FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(monitor_id)
        .fetch_one(&pool)
        .await
    };

    // Connected enabled probe -> neither flag set.
    assert_eq!(flags().await?, (false, false));

    // Switch probeId to disconnected probe -> allProbesDisconnected = true.
    svc.update_by(
        mp_tbl,
        UpdateBy::by_id(mp_id, obj(json!({ "probeId": probe_disconnected }))?, props.clone()),
    )
    .await?;
    assert_eq!(flags().await?, (false, true));

    // Disable probe -> isNoProbeEnabledOnThisMonitor = true, allDisconnected = false.
    svc.update_by(
        mp_tbl,
        UpdateBy::by_id(mp_id, obj(json!({ "isEnabled": false }))?, props.clone()),
    )
    .await?;
    assert_eq!(flags().await?, (true, false));

    // Re-enable then delete -> isNoProbeEnabledOnThisMonitor = true.
    svc.update_by(
        mp_tbl,
        UpdateBy::by_id(mp_id, obj(json!({ "isEnabled": true }))?, props.clone()),
    )
    .await?;
    assert_eq!(flags().await?, (false, true));
    svc.delete_by(mp_tbl, DeleteBy::by_id(mp_id, props.clone()))
        .await?;
    assert_eq!(flags().await?, (true, false));
    Ok(())
}

/// `A5-T2-11` (#16818): AutoRemediationRuleHooks defaults `remediationAction` to `"OneUptimeAI"`
/// (or `"Runbooks"` when `runbookId` is set), rejects `"Investigate"`, enforces `onlyIfOpenAfterMinutes <= 1440`,
/// shape (`investigates || fixes`), MCP/repo caps, and DataSecurityIssue/CloudSaving defaults & rules.
#[tokio::test]
async fn a5_t2_11_auto_remediation_rule_defaults_and_guards() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cache = Arc::new(LocalCacheBackend::new(64));
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_cache(cache.clone());
    let svc = build_service(&pool, &deps, None)?;

    let project = seed_project(&pool).await?;
    let user = seed_user(&pool, "ar-user").await?;
    seed_team_member(&pool, project, user, true).await?;
    let props = owner_props(user, project);
    let table = find_table("AutoRemediationRule").ok_or("AutoRemediationRule")?;

    // 1. Default remediationAction is "OneUptimeAI" (never invalid "Investigate").
    let created = svc
        .create(
            table,
            obj(json!({
                "projectId": project,
                "name": "Default AI Rule",
                "triggerEntityType": "Incident",
            }))?,
            &props,
            vec![],
        )
        .await?
        .record;
    assert_eq!(
        created.get("remediationAction").and_then(Value::as_str),
        Some("OneUptimeAI")
    );

    // 2. Reject invalid "Investigate", wait > 1440, investigates=false && fixes=false,
    //    CloudSaving with WithoutAsking on Production, and mismatched trigger criteria.
    for bad in [
        json!({ "projectId": project, "name": "Bad Action", "triggerEntityType": "Incident", "remediationAction": "Investigate" }),
        json!({ "projectId": project, "name": "Wait Too Long", "triggerEntityType": "Incident", "onlyIfOpenAfterMinutes": 1441 }),
        json!({ "projectId": project, "name": "No Work", "triggerEntityType": "Incident", "investigates": false, "fixes": false }),
        json!({ "projectId": project, "name": "Bad Cloud Saving", "triggerEntityType": "CloudSaving", "cloudSavingAutonomy": "WithoutAsking", "cloudSavingEnvironments": ["Production"] }),
        json!({ "projectId": project, "name": "Wrong Trigger Field", "triggerEntityType": "CloudSaving", "criteria": { "filters": [{ "field": "incidentSeverities", "operator": "Includes", "value": ["high"] }] } }),
    ] {
        assert!(svc
            .create(table, obj(bad)?, &props, vec![])
            .await
            .is_err());
    }

    // 3. DataSecurityIssue defaults apply cleanly.
    let dsi = svc
        .create(
            table,
            obj(json!({
                "projectId": project,
                "name": "Data Security Rule",
                "triggerEntityType": "DataSecurityIssue",
            }))?,
            &props,
            vec![],
        )
        .await?
        .record;
    assert_eq!(
        dsi.get("remediationAction").and_then(Value::as_str),
        Some("OneUptimeAI")
    );
    assert!(dsi.get("dataSecurityAnalyze").and_then(Value::as_str).is_some());
    assert!(dsi.get("dataSecurityContain").and_then(Value::as_str).is_some());
    assert!(dsi.get("dataSecurityFix").and_then(Value::as_str).is_some());
    assert!(dsi.get("dataSecurityJudge").and_then(Value::as_str).is_some());
    Ok(())
}

/// `A5-T2-12` (#16819), `A5-T2-13` (#16820), & `A5-T2-22` (#16829 hooks part):
/// - Workflow multi-row update scopes `graphRevision` via `find_rows_and_hold_update_to_them`.
/// - StatusPage guards `enableSmsSubscribers` against `Project.enableSmsNotifications`
///   and computes per-row `sendNextReportBy` across multi-page updates.
/// - WorkspaceNotificationRule refuses disagreeing `updatesToPost` across multi-row updates.
#[tokio::test]
async fn a5_t2_12_13_22_status_page_workflow_and_workspace_rule_multi_row_guards() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cache = Arc::new(LocalCacheBackend::new(64));
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_cache(cache.clone());
    let svc = build_service(&pool, &deps, None)?;

    let project_a = seed_project(&pool).await?;
    let project_b = seed_project(&pool).await?;
    let user_a = seed_user(&pool, "sp-a").await?;
    seed_team_member(&pool, project_a, user_a, true).await?;
    let props_a = owner_props(user_a, project_a);

    // 1. A5-T2-12: Workflow in project B has graphRevision = 42; multi-row update in project A
    //    must compute project A's graphRevision from project A's rows only (2, not 43).
    let wf_tbl = find_table("Workflow").ok_or("Workflow")?;
    let wf_a1 = Uuid::new_v4();
    let wf_a2 = Uuid::new_v4();
    let wf_b = Uuid::new_v4();
    for (id, pid, rev, name) in [
        (wf_a1, project_a, 1, "WF A1"),
        (wf_a2, project_a, 1, "WF A2"),
        (wf_b, project_b, 42, "WF B"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "graphRevision")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(id)
        .bind(pid)
        .bind(name)
        .bind(format!("wf-{}", id.simple()))
        .bind(rev)
        .execute(&pool)
        .await?;
    }
    let mut wf_update = UpdateBy::new(
        Map::new(),
        obj(json!({ "graph": { "nodes": [], "edges": [] } }))?,
        props_a.clone(),
    );
    wf_update.limit = 100;
    svc.update_by(wf_tbl, wf_update).await?;
    let rev_a1: i32 = sqlx::query_scalar(r#"SELECT "graphRevision" FROM "Workflow" WHERE "_id" = $1"#)
        .bind(wf_a1)
        .fetch_one(&pool)
        .await?;
    let rev_b: i32 = sqlx::query_scalar(r#"SELECT "graphRevision" FROM "Workflow" WHERE "_id" = $1"#)
        .bind(wf_b)
        .fetch_one(&pool)
        .await?;
    assert_eq!(rev_a1, 2, "must not read cross-tenant Workflow graphRevision");
    assert_eq!(rev_b, 42);

    // 2. A5-T2-13: StatusPage SMS guard + per-row sendNextReportBy on multi-page update.
    sqlx::query(r#"UPDATE "Project" SET "enableSmsNotifications" = false WHERE "_id" = $1"#)
        .bind(project_a)
        .execute(&pool)
        .await?;
    let sp_tbl = find_table("StatusPage").ok_or("StatusPage")?;
    assert!(svc
        .create(
            sp_tbl,
            obj(json!({
                "projectId": project_a,
                "name": "SMS Blocked Page",
                "enableSmsSubscribers": true,
            }))?,
            &props_a,
            vec![],
        )
        .await
        .is_err());

    let start_day = (Utc::now() + Duration::days(3)).to_rfc3339();
    let start_week = (Utc::now() + Duration::days(10)).to_rfc3339();
    let sp1 = svc
        .create(
            sp_tbl,
            obj(json!({
                "projectId": project_a,
                "name": "Page 1",
                "reportStartDateTime": start_day,
                "reportRecurringInterval": { "_type": "Recurring", "value": { "intervalType": "Day", "intervalCount": { "_type": "PositiveNumber", "value": 1 } } },
            }))?,
            &props_a,
            vec![],
        )
        .await?
        .record;
    let sp1_id = id_of(&sp1)?;
    let sp2 = svc
        .create(
            sp_tbl,
            obj(json!({
                "projectId": project_a,
                "name": "Page 2",
                "reportStartDateTime": start_week,
                "reportRecurringInterval": { "_type": "Recurring", "value": { "intervalType": "Week", "intervalCount": { "_type": "PositiveNumber", "value": 1 } } },
            }))?,
            &props_a,
            vec![],
        )
        .await?
        .record;
    let sp2_id = id_of(&sp2)?;

    // Enabling SMS subscribers on update is also refused while Project.enableSmsNotifications = false.
    assert!(svc
        .update_by(
            sp_tbl,
            UpdateBy::by_id(sp1_id, obj(json!({ "enableSmsSubscribers": true }))?, props_a.clone()),
        )
        .await
        .is_err());

    // Multi-page update enabling reports computes DIFFERENT per-row sendNextReportBy values!
    let mut sp_multi = UpdateBy::new(
        obj(json!({ "projectId": project_a }))?,
        obj(json!({ "isReportEnabled": true }))?,
        props_a.clone(),
    );
    sp_multi.limit = 100;
    svc.update_by(sp_tbl, sp_multi).await?;
    let next1: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "sendNextReportBy" FROM "StatusPage" WHERE "_id" = $1"#)
            .bind(sp1_id)
            .fetch_one(&pool)
            .await?;
    let next2: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "sendNextReportBy" FROM "StatusPage" WHERE "_id" = $1"#)
            .bind(sp2_id)
            .fetch_one(&pool)
            .await?;
    assert!(next1.is_some() && next2.is_some());
    assert_ne!(next1, next2, "multi-page update must persist per-row sendNextReportBy");

    // 3. A5-T2-22: WorkspaceNotificationRule multi-row update refuses disagreeing updatesToPost.
    let wnr_tbl = find_table("WorkspaceNotificationRule").ok_or("WorkspaceNotificationRule")?;
    let w1 = Uuid::new_v4();
    let w2 = Uuid::new_v4();
    for (id, name, updates_to_post) in [
        (w1, "Rule 1", json!(["incidentCreated"])),
        (w2, "Rule 2", json!(["incidentStateChanged"])),
    ] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationRule" ("_id", "version", "projectId", "name", "eventType", "workspaceType", "notificationRule")
               VALUES ($1, 1, $2, $3, 'On-Call Duty Policy', 'Slack', $4)"#,
        )
        .bind(id)
        .bind(project_a)
        .bind(name)
        .bind(json!({ "updatesToPost": updates_to_post, "shouldPostToExistingChannel": true }))
        .execute(&pool)
        .await?;
    }
    let mut wnr_multi = UpdateBy::new(
        obj(json!({ "projectId": project_a }))?,
        obj(json!({ "notificationRule": { "shouldPostToExistingChannel": false } }))?,
        props_a.clone(),
    );
    wnr_multi.limit = 100;
    assert!(
        svc.update_by(wnr_tbl, wnr_multi).await.is_err(),
        "multi-row update with disagreeing updatesToPost must be refused"
    );
    Ok(())
}

/// `A5-T2-15` (#16822), `A5-T2-16` (#16823), `A5-T2-20` (#16827), `A5-T5-02` (#16861),
/// and `A5-T5-04` (#16863 hooks half).
#[tokio::test]
async fn a5_t2_15_16_20_and_t5_02_04_hooks_regressions() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_a = seed_project(&pool).await?;
    let project_b = seed_project(&pool).await?;
    let user_a = seed_user(&pool, "misc-a").await?;
    seed_team_member(&pool, project_a, user_a, true).await?;
    let props_a = owner_props(user_a, project_a);

    let cache = Arc::new(LocalCacheBackend::new(64));
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_cache(cache.clone());
    let svc = build_service(&pool, &deps, None)?;

    // --- A5-T2-15: UserNotificationSetting.minimumSecurityCasePriorityId ---
    let prio_a = Uuid::new_v4();
    let prio_b = Uuid::new_v4();
    for (id, pid, name) in [(prio_a, project_a, "High A"), (prio_b, project_b, "High B")] {
        sqlx::query(
            r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, $3, $4, '#ff0000', 1)"#,
        )
        .bind(id)
        .bind(pid)
        .bind(name)
        .bind(format!("scp-{}", id.simple()))
        .execute(&pool)
        .await?;
    }
    let uns_tbl = find_table("UserNotificationSetting").ok_or("UserNotificationSetting")?;
    // Cross-project priority rejected on create.
    assert!(svc
        .create(
            uns_tbl,
            obj(json!({
                "projectId": project_a,
                "userId": user_a,
                "eventType": "Send notification when a security case opens or rises to my chosen priority",
                "minimumSecurityCasePriorityId": prio_b,
            }))?,
            &props_a,
            vec![],
        )
        .await
        .is_err());
    // Wrong event type rejected on create.
    assert!(svc
        .create(
            uns_tbl,
            obj(json!({
                "projectId": project_a,
                "userId": user_a,
                "eventType": "When incident is created",
                "minimumSecurityCasePriorityId": prio_a,
            }))?,
            &props_a,
            vec![],
        )
        .await
        .is_err());
    // Valid create succeeds, then cross-project update is rejected.
    let uns = svc
        .create(
            uns_tbl,
            obj(json!({
                "projectId": project_a,
                "userId": user_a,
                "eventType": "Send notification when a security case opens or rises to my chosen priority",
                "minimumSecurityCasePriorityId": prio_a,
            }))?,
            &props_a,
            vec![],
        )
        .await?
        .record;
    let uns_id = id_of(&uns)?;
    assert!(svc
        .update_by(
            uns_tbl,
            UpdateBy::by_id(
                uns_id,
                obj(json!({ "minimumSecurityCasePriorityId": prio_b }))?,
                props_a.clone(),
            ),
        )
        .await
        .is_err());

    // --- A5-T2-16: MonitorStatus repoints soft-deleted monitors & marks NetworkSite rollup ---
    let ms_tbl = find_table("MonitorStatus").ok_or("MonitorStatus")?;
    let st_op = Uuid::new_v4();
    let st_deg = Uuid::new_v4();
    let st_off = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState")
           VALUES ($1, 1, $4, 'Operational', 'op-a5', '#22c55e', 1, true, false),
                  ($2, 1, $4, 'Degraded', 'deg-a5', '#eab308', 2, false, false),
                  ($3, 1, $4, 'Offline', 'off-a5', '#ef4444', 3, false, true)"#,
    )
    .bind(st_op)
    .bind(st_deg)
    .bind(st_off)
    .bind(project_a)
    .execute(&pool)
    .await?;

    let site_id = Uuid::new_v4();
    let far_future = Utc::now() + Duration::hours(2);
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "nextRollupDueAt")
           VALUES ($1, 1, $2, 'HQ Site', $3, $4)"#,
    )
    .bind(site_id)
    .bind(project_a)
    .bind(format!("site-{}", site_id.simple()))
    .bind(far_future)
    .execute(&pool)
    .await?;

    // Soft-deleted monitor referencing `st_deg` would cause FK 23503 if not repointed!
    let soft_deleted_mon = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "deletedAt")
           VALUES ($1, 1, $2, 'Old Mon', $3, 'Ping', $4, NOW())"#,
    )
    .bind(soft_deleted_mon)
    .bind(project_a)
    .bind(format!("old-mon-{}", soft_deleted_mon.simple()))
    .bind(st_deg)
    .execute(&pool)
    .await?;

    // Update priority -> marks NetworkSite.nextRollupDueAt = NOW().
    svc.update_by(
        ms_tbl,
        UpdateBy::by_id(st_deg, obj(json!({ "priority": 4 }))?, props_a.clone()),
    )
    .await?;
    let due_after_upd: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "nextRollupDueAt" FROM "NetworkSite" WHERE "_id" = $1"#)
            .bind(site_id)
            .fetch_one(&pool)
            .await?;
    assert!(due_after_upd < far_future);

    // Reset rollup timestamp into future, move status in list -> pulls nextRollupDueAt back to NOW().
    sqlx::query(r#"UPDATE "NetworkSite" SET "nextRollupDueAt" = $2 WHERE "_id" = $1"#)
        .bind(site_id)
        .bind(far_future)
        .execute(&pool)
        .await?;
    svc.move_in_list(ms_tbl, st_deg, st_off, &props_a).await?;
    let due_after_move: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "nextRollupDueAt" FROM "NetworkSite" WHERE "_id" = $1"#)
            .bind(site_id)
            .fetch_one(&pool)
            .await?;
    assert!(due_after_move < far_future);

    // Delete `st_deg` -> repoints soft-deleted monitor to surviving status & succeeds without FK error!
    sqlx::query(r#"UPDATE "NetworkSite" SET "nextRollupDueAt" = $2 WHERE "_id" = $1"#)
        .bind(site_id)
        .bind(far_future)
        .execute(&pool)
        .await?;
    svc.delete_by(ms_tbl, DeleteBy::by_id(st_deg, props_a.clone()))
        .await?;
    let repointed_status: Uuid = sqlx::query_scalar(
        r#"SELECT "currentMonitorStatusId" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(soft_deleted_mon)
    .fetch_one(&pool)
    .await?;
    assert_eq!(repointed_status, st_op);
    let due_after_del: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "nextRollupDueAt" FROM "NetworkSite" WHERE "_id" = $1"#)
            .bind(site_id)
            .fetch_one(&pool)
            .await?;
    assert!(due_after_del < far_future);

    // --- A5-T2-20: UserEmailChangeHooks writes & clears newUnverifiedTemporaryEmailExpires ---
    let user_tbl = find_table("User").ok_or("User")?;
    let reauth_sess = format!("sess-{}", Uuid::new_v4().simple());
    cache
        .set(
            &format!("reauthentication:confirmed:{reauth_sess}"),
            json!({ "userId": user_a.to_string(), "confirmedAt": Utc::now().timestamp_millis() })
                .to_string(),
            std::time::Duration::from_secs(600),
        )
        .await?;
    let mut email_props = props_a.clone();
    email_props.session_id = Some(reauth_sess);
    svc.update_by(
        user_tbl,
        UpdateBy::by_id(
            user_a,
            obj(json!({ "email": "next-address@example.com" }))?,
            email_props.clone(),
        ),
    )
    .await?;
    let (staged_email, exp_staged): (Option<String>, Option<DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "newUnverifiedTemporaryEmail", "newUnverifiedTemporaryEmailExpires" FROM "User" WHERE "_id" = $1"#,
    )
    .bind(user_a)
    .fetch_one(&pool)
    .await?;
    assert_eq!(staged_email.as_deref(), Some("next-address@example.com"));
    assert!(
        exp_staged.is_some_and(|t| t > Utc::now() + Duration::hours(23)),
        "staging newUnverifiedTemporaryEmail must write +24h expiry"
    );
    svc.update_by(
        user_tbl,
        UpdateBy::by_id(
            user_a,
            obj(json!({ "newUnverifiedTemporaryEmail": null }))?,
            email_props,
        ),
    )
    .await?;
    let exp_cleared: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "newUnverifiedTemporaryEmailExpires" FROM "User" WHERE "_id" = $1"#,
    )
    .bind(user_a)
    .fetch_one(&pool)
    .await?;
    assert_eq!(exp_cleared, None);

    // --- A5-T5-02: BackupSetting Azure SAS ("sas") + US Gov ("usgov") + timeOfDay 6h/12h ---
    let bs_tbl = find_table("BackupSetting").ok_or("BackupSetting")?;
    let bs = svc
        .create(
            bs_tbl,
            obj(json!({
                "name": "Azure Gov Backup",
                "destinationType": "azure-blob",
                "schedule": "every-6-hours",
                "timeOfDay": "03:30",
                "destinationConfig": {
                    "accountName": "contosogovbackup",
                    "container": "backups",
                    "authentication": "sas",
                    "cloud": "usgov",
                },
                "destinationSecrets": {
                    "sasToken": "sv=2022-11-02&ss=b&srt=co&sp=rwdlac&se=2030-01-01T00:00:00Z&sig=abc"
                }
            }))?,
            &InteractionProps::root(),
            vec![],
        )
        .await?
        .record;
    assert_eq!(
        bs.get("destinationConfig")
            .and_then(|c| c.get("authentication"))
            .and_then(Value::as_str),
        Some("sas")
    );
    assert_eq!(
        bs.get("destinationConfig")
            .and_then(|c| c.get("cloud"))
            .and_then(Value::as_str),
        Some("usgov")
    );
    let now_01 = Utc.with_ymd_and_hms(2026, 6, 1, 1, 0, 0).single().ok_or("ts")?;
    let now_04 = Utc.with_ymd_and_hms(2026, 6, 1, 4, 0, 0).single().ok_or("ts")?;
    assert_eq!(
        compute_next_backup_at(now_01, "03:30", "every-6-hours", 0),
        Utc.with_ymd_and_hms(2026, 6, 1, 3, 30, 0).single().ok_or("ts")?
    );
    assert_eq!(
        compute_next_backup_at(now_04, "03:30", "every-6-hours", 0),
        Utc.with_ymd_and_hms(2026, 6, 1, 9, 30, 0).single().ok_or("ts")?
    );
    assert_eq!(
        compute_next_backup_at(now_04, "03:30", "every-12-hours", 0),
        Utc.with_ymd_and_hms(2026, 6, 1, 15, 30, 0).single().ok_or("ts")?
    );

    // --- A5-T5-04 (hooks half): TeamBuiltInProtectionHooks gates SCIM lock on is_feature_active("scim") ---
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM" ("_id", "version", "projectId", "name", "bearerToken", "enablePushGroups")
           VALUES ($1, 1, $2, 'Okta SCIM', 'tok', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_a)
    .execute(&pool)
    .await?;

    let team_tbl = find_table("Team").ok_or("Team")?;
    let ce_deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_enterprise_features(Arc::new(CommunityEditionFeatures));
    let ce_svc = build_service(&pool, &ce_deps, None)?;
    // CE / inactive SCIM MUST allow team creation & deletion even with enablePushGroups = true!
    let created_team = ce_svc
        .create(
            team_tbl,
            obj(json!({ "projectId": project_a, "name": "CE Team Unlocked" }))?,
            &props_a,
            vec![],
        )
        .await?
        .record;
    let created_team_id = id_of(&created_team)?;
    ce_svc
        .delete_by(team_tbl, DeleteBy::by_id(created_team_id, props_a.clone()))
        .await?;

    // Active SCIM MUST block non-root team creation!
    let ee_deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_enterprise_features(Arc::new(ScimActiveFeatures));
    let ee_svc = build_service(&pool, &ee_deps, None)?;
    assert!(ee_svc
        .create(
            team_tbl,
            obj(json!({ "projectId": project_a, "name": "EE Team Blocked" }))?,
            &props_a,
            vec![],
        )
        .await
        .is_err());

    Ok(())
}
