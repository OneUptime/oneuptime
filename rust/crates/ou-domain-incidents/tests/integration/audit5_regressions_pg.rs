//! Audit Round 5 live PostgreSQL + HTTP + Cache regression tests for `ou-domain-incidents`
//! covering ALL 8 findings:
//! - `A5-T2-02` (`#16809`, P0): `NotificationMethodHooks::on_before_delete` pins and scopes
//!   deletes via `find_rows_and_hold_delete_to_them` (preventing cross-user `UserNotificationRule`
//!   mass-deletion), and `UserWebhook` create/update enforces SSRF protection.
//! - `A5-T2-08` (`#16815`, P1): `UserWebhook`, `UserSlack`, `UserMicrosoftTeams`, and
//!   `UserMattermost` seed default `UserNotificationRule` entries on create.
//! - `A5-T2-09` (`#16816`, P1): `track_action_items_from_postmortem` handles checked items
//!   without HTTP 422 on `closedAt`, parses only the Action Items section (`-`/`*`, due dates in
//!   caller timezone), and writes a single consolidated `IncidentFeed` summary entry.
//! - `A5-T2-14` (`#16821`, P1): `PublicNoteApprovalStepHooks` (`create`, `update`, `move_in_list`,
//!   `delete`) and `reconcile_waiting_public_notes_for_team_change` / `PublicNoteApproverChanges`
//!   reconcile `WaitingForApproval` public notes, stale chat messages, and approval requests.
//! - `A5-T2-18` (`#16825`, P1): `ReminderRuleHooks::on_move_in_list_success` refreshes
//!   `nextReminderNotificationAt` on open incidents, alerts, and scheduled maintenance events.
//! - `A5-T2-21` (`#16828`, P2): `HolidayCalendarHooks` captures affected schedules before delete
//!   and refreshes their rosters on delete; `EscalationRuleHooks` invalidates `OnDutyPoliciesCache`
//!   on update and `move_in_list`.
//! - `A5-T2-22` (`#16829`, P2): `PostmortemActionItemHooks` records an `IncidentFeed` deletion
//!   entry on delete.
//! - `A5-T3-06` (`#16835`, P1): `IncidentsHookDeps` external `postmortemNote` change callback
//!   fires on external edits and suppresses echo loops when `UpdateBy.misc_data_props` sets
//!   `postmortemCollabWriteback = true`.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, InteractionProps, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission, UserType,
};
use ou_domain_incidents::build_router;
use ou_domain_incidents::hooks::{
    reconcile_waiting_public_notes_for_team_change, register_model_hooks, IncidentsHookDeps,
    PostmortemExternalNoteChangeCallback, PublicNoteApproverChanges,
    ON_DUTY_POLICIES_CACHE_NAMESPACE, POSTMORTEM_COLLAB_WRITEBACK_KEY,
};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, ManualClock, RecordingNotificationDispatcher,
    UnconfiguredAiDraftProvider, UnconfiguredTranscriptProvider,
};
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "audit5-w3-test-encryption-secret-0123456789";

fn tbl(name: &str) -> TestResult<&'static ou_schema_ir::PgTableDescriptor> {
    find_table(name).ok_or_else(|| format!("missing table {name}").into())
}

fn obj(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn id_of(row: &PgRow) -> TestResult<Uuid> {
    let raw = row
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id")?;
    Ok(Uuid::parse_str(raw)?)
}

fn build_service(
    pool: &PgPool,
    cache: Option<Arc<dyn CacheBackend>>,
    postmortem_cb: Option<PostmortemExternalNoteChangeCallback>,
) -> TestResult<Arc<PgService>> {
    let mut registry = PgHookRegistry::new();
    let base_deps = ModelHookDeps::default().with_postgres(pool.clone());
    register_base_model_hooks(&mut registry, &base_deps)?;
    let mut deps = IncidentsHookDeps::new(false)
        .with_postgres(pool.clone())
        .with_encryption_secret(SECRET)
        .with_dashboard_url(DashboardUrl::new(true, "app.example.test"));
    if let Some(c) = cache {
        deps = deps.with_cache(c);
    }
    if let Some(cb) = postmortem_cb {
        deps = deps.with_postmortem_external_note_change(cb);
    }
    register_model_hooks(&mut registry, &deps)?;
    let cfg = PgServiceConfig {
        hooks: registry,
        encryption_secret: SECRET.to_string(),
        ..PgServiceConfig::default()
    };
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        cfg,
    )))
}

async fn seed_user(pool: &PgPool, email: &str, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, TRUE, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(email)
    .bind(name)
    .bind(format!("user-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_project(pool: &PgPool, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("slug-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_team_and_member(
    pool: &PgPool,
    project_id: Uuid,
    team_name: &str,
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
    .bind(team_name)
    .bind(format!("team-{}", team_id.simple()))
    .execute(pool)
    .await?;
    add_team_member(pool, project_id, team_id, user_id, accepted).await?;
    Ok(team_id)
}

async fn add_team_member(
    pool: &PgPool,
    project_id: Uuid,
    team_id: Uuid,
    user_id: Uuid,
    accepted: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TeamMember"
           ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .bind(accepted)
    .execute(pool)
    .await?;
    Ok(id)
}

fn props_with_permissions(
    user_id: Uuid,
    project_id: Uuid,
    perms: Vec<UserPermission>,
) -> InteractionProps {
    let mut tenant_map = HashMap::new();
    tenant_map.insert(
        project_id.to_string().to_lowercase(),
        UserTenantAccessPermission {
            permissions: perms,
            is_sso_sign_in_awaited: false,
        },
    );
    InteractionProps {
        is_root: false,
        is_master_admin: false,
        user_type: UserType::User,
        user_id: Some(user_id.to_string()),
        tenant_id: Some(project_id.to_string()),
        user_global_access_permission: Some(UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        }),
        user_tenant_access_permission: tenant_map,
        current_plan: Some(PlanType::Enterprise),
        ..InteractionProps::public()
    }
}

fn owner_props(user_id: Uuid, project_id: Uuid) -> InteractionProps {
    props_with_permissions(
        user_id,
        project_id,
        vec![UserPermission::allow("ProjectOwner")],
    )
}

async fn seed_incident_basics(pool: &PgPool, project_id: Uuid) -> TestResult<(Uuid, Uuid, Uuid)> {
    let created_state = Uuid::new_v4();
    let resolved_state = Uuid::new_v4();
    let severity = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState"
           ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES
             ($1, 1, $3, 'Investigating', 'inv', '#ff0000', 1, TRUE, FALSE),
             ($2, 1, $3, 'Resolved', 'res', '#00ff00', 2, FALSE, TRUE)"#,
    )
    .bind(created_state)
    .bind(resolved_state)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'crit', '#ff0000', 1)"#,
    )
    .bind(severity)
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok((created_state, resolved_state, severity))
}

// ============================================================================
// A5-T2-02: Cross-user NotificationMethod delete isolation + UserWebhook SSRF
// ============================================================================

#[tokio::test]
async fn a5_t2_02_notification_method_delete_isolation_and_webhook_ssrf_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = build_service(&pool, None, None)?;
    let project_id = seed_project(&pool, "Method Isolation").await?;
    let user_a = seed_user(&pool, "alice-a5@example.test", "Alice").await?;
    let user_b = seed_user(&pool, "bob-a5@example.test", "Bob").await?;
    let (_, _, inc_sev) = seed_incident_basics(&pool, project_id).await?;
    let root = InteractionProps::root();

    // Seed two UserEmail methods for Alice (>= 2 triggers multi-row CurrentUser delete!) and one for Bob.
    let email_tbl = tbl("UserEmail")?;
    let email_a1 = id_of(
        &service
            .create(
                email_tbl,
                obj(json!({
                    "projectId": project_id.to_string(),
                    "userId": user_a.to_string(),
                    "email": "alice1@example.test",
                    "isVerified": true,
                })),
                &root,
                Vec::new(),
            )
            .await?
            .record,
    )?;
    let email_a2 = id_of(
        &service
            .create(
                email_tbl,
                obj(json!({
                    "projectId": project_id.to_string(),
                    "userId": user_a.to_string(),
                    "email": "alice2@example.test",
                    "isVerified": true,
                })),
                &root,
                Vec::new(),
            )
            .await?
            .record,
    )?;
    let email_b = id_of(
        &service
            .create(
                email_tbl,
                obj(json!({
                    "projectId": project_id.to_string(),
                    "userId": user_b.to_string(),
                    "email": "bob@example.test",
                    "isVerified": true,
                })),
                &root,
                Vec::new(),
            )
            .await?
            .record,
    )?;

    // Seed UserNotificationRule rows referencing Alice's two emails and Bob's email.
    let rule_a1 = Uuid::new_v4();
    let rule_a2 = Uuid::new_v4();
    let rule_b = Uuid::new_v4();
    for (rid, uid, eid) in [
        (rule_a1, user_a, email_a1),
        (rule_a2, user_a, email_a2),
        (rule_b, user_b, email_b),
    ] {
        sqlx::query(
            r#"INSERT INTO "UserNotificationRule"
               ("_id", "version", "projectId", "userId", "userEmailId", "incidentSeverityId",
                "ruleType", "notifyAfterMinutes", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, 'When incident on-call policy is executed', 0, NOW(), NOW())"#,
        )
        .bind(rid)
        .bind(project_id)
        .bind(uid)
        .bind(eid)
        .bind(inc_sev)
        .execute(&pool)
        .await?;
    }

    // Alice issues a multi-row delete scoped only by projectId (no `_id`, no `userId`) as a
    // regular CurrentUser member: MUST delete only Alice's methods and Alice's rules, NEVER Bob's!
    let alice_props = props_with_permissions(
        user_a,
        project_id,
        vec![UserPermission::allow("ProjectMember")],
    );
    let mut del_by = DeleteBy::new(
        obj(json!({ "projectId": project_id.to_string() })),
        alice_props,
    );
    del_by.limit = 100;
    let deleted = service.delete_by(email_tbl, del_by).await?;
    assert_eq!(
        deleted, 2,
        "Alice must delete only her own 2 UserEmail rows"
    );

    let bob_email_alive: bool =
        sqlx::query_scalar(r#"SELECT "deletedAt" IS NULL FROM "UserEmail" WHERE "_id" = $1"#)
            .bind(email_b)
            .fetch_one(&pool)
            .await?;
    assert!(bob_email_alive, "Bob's UserEmail must remain untouched");

    let bob_rule_alive: bool = sqlx::query_scalar(
        r#"SELECT "deletedAt" IS NULL FROM "UserNotificationRule" WHERE "_id" = $1"#,
    )
    .bind(rule_b)
    .fetch_one(&pool)
    .await?;
    assert!(
        bob_rule_alive,
        "Bob's UserNotificationRule must NOT be wiped by Alice's multi-row UserEmail delete"
    );

    let alice_rules_alive: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "UserNotificationRule"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind([rule_a1, rule_a2])
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        alice_rules_alive, 0,
        "Alice's 2 UserNotificationRule rows must be removed when her emails are deleted"
    );

    // Part 2: UserWebhook SSRF validation on create & update.
    let wh_tbl = tbl("UserWebhook")?;
    for blocked in [
        "http://169.254.169.254/latest/meta-data/",
        "http://127.0.0.1/hook",
        "http://[::1]/hook",
        "http://localhost/hook",
        "http://metadata.google.internal/computeMetadata/v1/",
        "http://10.0.0.5/internal",
        "http://192.168.1.10/internal",
        "http://[::ffff:169.254.169.254]/",
        "http://webhook.default.svc.cluster.local/hook",
        "http://oneuptime-postgresql:5432/",
    ] {
        let res = service
            .create(
                wh_tbl,
                obj(json!({
                    "projectId": project_id.to_string(),
                    "userId": user_a.to_string(),
                    "name": "SSRF Attempt",
                    "webhookUrl": blocked,
                })),
                &root,
                Vec::new(),
            )
            .await;
        assert!(
            matches!(res, Err(DbError::BadData(_))),
            "UserWebhook create must block SSRF target {blocked}, got {res:?}"
        );
    }

    // Valid public IP target succeeds on create.
    let wh_id = id_of(
        &service
            .create(
                wh_tbl,
                obj(json!({
                    "projectId": project_id.to_string(),
                    "userId": user_a.to_string(),
                    "name": "Public Hook",
                    "webhookUrl": "https://93.184.216.34/oncall",
                })),
                &root,
                Vec::new(),
            )
            .await?
            .record,
    )?;

    // SSRF targets are also blocked on update.
    for blocked in [
        "http://169.254.169.254/latest/meta-data/",
        "http://127.0.0.1:8080/admin",
        "http://[::1]/admin",
        "http://10.0.0.9/internal",
    ] {
        let res = service
            .update_by(
                wh_tbl,
                UpdateBy::by_id(wh_id, obj(json!({ "webhookUrl": blocked })), root.clone()),
            )
            .await;
        assert!(
            matches!(res, Err(DbError::BadData(_))),
            "UserWebhook update must block SSRF target {blocked}, got {res:?}"
        );
    }

    // Valid public update succeeds.
    service
        .update_by(
            wh_tbl,
            UpdateBy::by_id(
                wh_id,
                obj(json!({ "webhookUrl": "https://93.184.216.34/oncall-v2" })),
                root,
            ),
        )
        .await?;
    Ok(())
}

// ============================================================================
// A5-T2-08: Default UserNotificationRule seeding on Webhook/Slack/Teams/Mattermost
// ============================================================================

#[tokio::test]
async fn a5_t2_08_default_notification_rules_seeded_on_webhook_and_workspace_create_pg(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = build_service(&pool, None, None)?;
    let project_id = seed_project(&pool, "Rule Defaults").await?;
    let user_id = seed_user(&pool, "pager-a5@example.test", "Pager").await?;
    let _ = seed_team_and_member(&pool, project_id, "Ops", user_id, true).await?;
    let _ = seed_incident_basics(&pool, project_id).await?;
    let alert_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'high', '#ff8800', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Seed workspace user auth tokens for Slack, MicrosoftTeams, Mattermost.
    for (ws_type, ws_uid) in [
        ("Slack", "U_SLACK_1"),
        ("MicrosoftTeams", "U_TEAMS_1"),
        ("Mattermost", "U_MM_1"),
    ] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserAuthToken"
               ("_id", "version", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken", "miscData")
               VALUES ($1, 1, $2, $3, $4, $5, 'tok', '{"userName":"pager"}'::jsonb)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .bind(ws_type)
        .bind(ws_uid)
        .execute(&pool)
        .await?;
    }

    // Configure a custom defaultPagingLadder wait for Webhook (5 min) while leaving Slack/Teams/MM
    // to immediate steps by also including them at 0 min.
    sqlx::query(
        r#"UPDATE "Project"
           SET "defaultPagingLadder" = '[
             {"channel":"Webhook","notifyAfterMinutes":5},
             {"channel":"Slack","notifyAfterMinutes":0},
             {"channel":"MicrosoftTeams","notifyAfterMinutes":0},
             {"channel":"Mattermost","notifyAfterMinutes":0}
           ]'::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let root = InteractionProps::root();
    let wh_id = id_of(
        &service
            .create(
                tbl("UserWebhook")?,
                obj(json!({
                    "projectId": project_id.to_string(),
                    "userId": user_id.to_string(),
                    "name": "Ops Hook",
                    "webhookUrl": "https://93.184.216.34/page",
                })),
                &root,
                Vec::new(),
            )
            .await?
            .record,
    )?;
    let slack_id = id_of(
        &service
            .create(
                tbl("UserSlack")?,
                obj(json!({
                    "projectId": project_id.to_string(),
                    "userId": user_id.to_string(),
                })),
                &root,
                Vec::new(),
            )
            .await?
            .record,
    )?;
    let teams_id = id_of(
        &service
            .create(
                tbl("UserMicrosoftTeams")?,
                obj(json!({
                    "projectId": project_id.to_string(),
                    "userId": user_id.to_string(),
                })),
                &root,
                Vec::new(),
            )
            .await?
            .record,
    )?;
    let mm_id = id_of(
        &service
            .create(
                tbl("UserMattermost")?,
                obj(json!({
                    "projectId": project_id.to_string(),
                    "userId": user_id.to_string(),
                })),
                &root,
                Vec::new(),
            )
            .await?
            .record,
    )?;

    // Each of the 4 channels must have 4 severity-scoped rules + 2 shift rules = 6 rows.
    for (col, method_id, expected_wait) in [
        ("userWebhookId", wh_id, 5_i32),
        ("userSlackId", slack_id, 0_i32),
        ("userMicrosoftTeamsId", teams_id, 0_i32),
        ("userMattermostId", mm_id, 0_i32),
    ] {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*)::bigint FROM "UserNotificationRule"
               WHERE "projectId" = $1 AND "userId" = $2 AND "{col}" = $3 AND "deletedAt" IS NULL"#
        )))
        .bind(project_id)
        .bind(user_id)
        .bind(method_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(count, 6, "{col} should seed 6 default rules");

        let incident_wait: i32 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "notifyAfterMinutes" FROM "UserNotificationRule"
               WHERE "projectId" = $1 AND "{col}" = $2
                 AND "ruleType" = 'When incident on-call policy is executed'
                 AND "deletedAt" IS NULL
               LIMIT 1"#
        )))
        .bind(project_id)
        .bind(method_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            incident_wait, expected_wait,
            "{col} should honor Project.defaultPagingLadder wait"
        );
    }
    Ok(())
}

// ============================================================================
// A5-T2-09: track_action_items_from_postmortem HTTP 200 on checked items,
// section scoping, timezone due dates, and consolidated IncidentFeed summary
// ============================================================================

#[tokio::test]
async fn a5_t2_09_track_action_items_from_postmortem_checked_due_date_section_and_feed_pg(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = build_service(&pool, None, None)?;
    let project_id = seed_project(&pool, "Postmortem Track").await?;
    let user_id = seed_user(&pool, "sre-a5@example.test", "Maya SRE").await?;
    let (created_state, _, inc_sev) = seed_incident_basics(&pool, project_id).await?;
    let team_id = seed_team_and_member(&pool, project_id, "SRE", user_id, true).await?;

    let incident_id = Uuid::new_v4();
    let postmortem_note = "\
## Summary
- [ ] Summary checkbox must be ignored

## Action Items
- [ ] Add pool alert (due 2026-11-20)
  - [ ] Nested sub-item must be ignored
* [x] Rotate signing keys
* [X] Verify failover drill
- [x] Archive old token

## Timeline
- [ ] Timeline checkbox must be ignored
";
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
            "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix",
            "postmortemNote", "declaredAt", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'DB Outage', 'db-outage', $3, $4, 1, 'INC-1', $5, NOW(), NOW(), NOW())"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(created_state)
    .bind(inc_sev)
    .bind(postmortem_note)
    .execute(&pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        user_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectUser"),
                UserPermission::allow("ReadProjectIncident"),
                UserPermission::allow("ReadIncidentPostmortemActionItem"),
                UserPermission::allow("CreateIncidentPostmortemActionItem"),
            ],
            is_sso_sign_in_awaited: false,
        },
        vec![team_id.to_string()],
    );
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: Some(Uuid::new_v4().to_string()),
        is_master_admin: false,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    })?;

    let state = IncidentsDomainState::new(
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        Arc::new(UnconfiguredAiDraftProvider),
        Arc::new(UnconfiguredTranscriptProvider),
        Arc::new(RecordingNotificationDispatcher::default()),
        SECRET.to_string(),
        Arc::new(ManualClock::new(Utc::now())),
        IncidentsSharedParts::in_process(),
    );
    state.set_record_service(service);
    let app = build_router(state);

    let req = Request::builder()
        .method(Method::POST)
        .uri("/incident-postmortem-action-item/track-from-postmortem")
        .header("content-type", "application/json")
        .header("tenantid", project_id.to_string())
        .header("authorization", format!("Bearer {jwt}"))
        .body(Body::from(
            json!({
                "incidentId": incident_id.to_string(),
                "timezone": "Europe/Berlin",
            })
            .to_string(),
        ))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let body: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status, StatusCode::OK, "expected 200 OK, got {body}");
    assert_eq!(body, json!({ "trackedCount": 4, "listedCount": 4 }));

    // Verify rows in IncidentPostmortemActionItem: checked items are Done with server-stamped
    // closedAt/closedByUserId; open item carries dueDate = 2026-11-19T23:00:00Z (Europe/Berlin).
    type ActionItemDbRow = (
        String,
        String,
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
        Option<Uuid>,
    );
    let rows: Vec<ActionItemDbRow> = sqlx::query_as(
        r#"SELECT "title", "status", "dueDate", "closedAt", "closedByUserId"
           FROM "IncidentPostmortemActionItem"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL
           ORDER BY "title" ASC"#,
    )
    .bind(incident_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(rows.len(), 4);

    let open_row = rows
        .iter()
        .find(|r| r.0 == "Add pool alert")
        .ok_or("missing Add pool alert")?;
    assert_eq!(open_row.1, "Open");
    assert_eq!(
        open_row.2.map(|d| d.to_rfc3339()),
        Some("2026-11-19T23:00:00+00:00".to_string())
    );
    assert!(open_row.3.is_none());

    for done_title in [
        "Archive old token",
        "Rotate signing keys",
        "Verify failover drill",
    ] {
        let done_row = rows.iter().find(|r| r.0 == done_title).ok_or(done_title)?;
        assert_eq!(done_row.1, "Done", "{done_title} must be Done");
        assert!(
            done_row.3.is_some(),
            "{done_title} must have server-stamped closedAt"
        );
        assert_eq!(
            done_row.4,
            Some(user_id),
            "{done_title} must stamp closedByUserId"
        );
    }

    // Verify EXACTLY ONE consolidated IncidentFeed entry (zero per-item spam!).
    let feeds: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown"
           FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        feeds.len(),
        1,
        "expected exactly 1 consolidated feed entry, got {feeds:?}"
    );
    assert_eq!(
        feeds[0],
        "📝 Tracked 4 action items from the postmortem: **Add pool alert**; **Rotate signing keys**; **Verify failover drill** and 1 more."
    );
    Ok(())
}

// ============================================================================
// A5-T2-14: PublicNoteApprovalStepHooks + TeamMember change reconciliation
// ============================================================================

#[tokio::test]
async fn a5_t2_14_public_note_approver_reconciliation_on_steps_and_team_change_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = build_service(&pool, None, None)?;
    let project_id = seed_project(&pool, "Approval Reconcile").await?;
    let user_a = seed_user(&pool, "author-a5@example.test", "Author").await?;
    let user_b = seed_user(&pool, "bob-approver@example.test", "Bob").await?;
    let user_c = seed_user(&pool, "carol-approver@example.test", "Carol").await?;
    let user_d = seed_user(&pool, "dan-approver@example.test", "Dan").await?;
    let (created_state, _, inc_sev) = seed_incident_basics(&pool, project_id).await?;
    let team_id = seed_team_and_member(&pool, project_id, "Comms", user_b, true).await?;
    let carol_member_id = add_team_member(&pool, project_id, team_id, user_c, false).await?;
    let _ = seed_team_and_member(&pool, project_id, "Legal", user_d, true).await?;

    sqlx::query(
        r#"UPDATE "Project"
           SET "requireApprovalForIncidentPublicNotes" = TRUE
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let props = owner_props(user_a, project_id);
    let step_tbl = tbl("PublicNoteApprovalStep")?;
    let step1_id = id_of(
        &service
            .create_with(
                step_tbl,
                CreateBy::new(
                    obj(json!({
                        "projectId": project_id.to_string(),
                        "eventType": "Incident",
                        "order": 1,
                        "name": "Comms Review",
                        "approverTeams": [{ "_id": team_id.to_string() }],
                    })),
                    props.clone(),
                ),
            )
            .await?
            .record,
    )?;

    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
            "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix",
            "declaredAt", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'API Latency', 'api-lat', $3, $4, 1, 'INC-1', NOW(), NOW(), NOW())"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(created_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    // Author A submits a public note -> held for approval; Bob (accepted on Comms) gets claimed,
    // Carol (unaccepted) and Author A do NOT.
    let note_row = service
        .create_with(
            tbl("IncidentPublicNote")?,
            CreateBy::new(
                obj(json!({
                    "projectId": project_id.to_string(),
                    "incidentId": inc_id.to_string(),
                    "note": "Investigating elevated latency.",
                })),
                props.clone(),
            ),
        )
        .await?
        .record;
    let note_id = id_of(&note_row)?;
    let submitted_at = note_row
        .get("approval")
        .and_then(|v| v.get("submittedAt"))
        .and_then(Value::as_str)
        .ok_or("missing submittedAt")?
        .to_string();

    let count_reqs = |uid: Uuid, sid: Uuid, kind: &'static str, is_final: bool| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                r#"SELECT COUNT(*)::bigint FROM "PublicNoteApprovalRequest"
                   WHERE "noteId" = $1 AND "userId" = $2 AND "stepId" = $3
                     AND "kind" = $4 AND "isFinal" = $5"#,
            )
            .bind(note_id)
            .bind(uid)
            .bind(sid.to_string())
            .bind(kind)
            .bind(is_final)
            .fetch_one(&pool)
            .await
        }
    };
    assert_eq!(
        count_reqs(user_b, step1_id, "Notifications", false).await?,
        1
    );
    assert_eq!(count_reqs(user_b, step1_id, "Chat", true).await?, 1);
    assert_eq!(
        count_reqs(user_c, step1_id, "Notifications", false).await?,
        0
    );
    assert_eq!(
        count_reqs(user_a, step1_id, "Notifications", false).await?,
        0
    );

    // Seed a kept WorkspacePublicNoteApprovalMessage for Bob on Step 1 with isFinal=true.
    let kept_msg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "WorkspacePublicNoteApprovalMessage"
           ("_id", "version", "projectId", "userId", "incidentPublicNoteId", "recordId",
            "workspaceType", "workspaceProjectId", "channelId", "messageId",
            "submittedAt", "stepId", "isFinal", "isEdit", "textDigest", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, 'Slack', 'T1', 'D1', '123.456',
                   $6, $7, TRUE, FALSE, 'digest', NOW(), NOW())"#,
    )
    .bind(kept_msg_id)
    .bind(project_id)
    .bind(user_b)
    .bind(note_id)
    .bind(inc_id)
    .bind(&submitted_at)
    .bind(step1_id.to_string())
    .execute(&pool)
    .await?;

    // 1. on_create_success: adding Step 2 flips Step 1 isFinal from true -> false.
    let step2_id = id_of(
        &service
            .create_with(
                step_tbl,
                CreateBy::new(
                    obj(json!({
                        "projectId": project_id.to_string(),
                        "eventType": "Incident",
                        "order": 2,
                        "name": "Legal Review",
                        "approverUsers": [{ "_id": user_d.to_string() }],
                    })),
                    props.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let msg_deleted: bool = sqlx::query_scalar(
        r#"SELECT "deletedAt" IS NOT NULL FROM "WorkspacePublicNoteApprovalMessage" WHERE "_id" = $1"#,
    )
    .bind(kept_msg_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        msg_deleted,
        "stale isFinal=true chat message must be released"
    );
    assert_eq!(count_reqs(user_b, step1_id, "Chat", true).await?, 0);
    assert_eq!(count_reqs(user_b, step1_id, "Chat", false).await?, 1);
    assert_eq!(
        count_reqs(user_b, step1_id, "Notifications", false).await?,
        1,
        "Notifications claim must not duplicate"
    );

    // 2. on_update_success: adding Dan directly to Step 1 claims Dan on Step 1.
    service
        .update_by(
            step_tbl,
            UpdateBy::by_id(
                step1_id,
                obj(json!({ "approverUsers": [{ "_id": user_d.to_string() }] })),
                props.clone(),
            ),
        )
        .await?;
    assert_eq!(
        count_reqs(user_d, step1_id, "Notifications", false).await?,
        1
    );
    assert_eq!(count_reqs(user_d, step1_id, "Chat", false).await?, 1);

    // 3. on_move_in_list_success: moving Step 2 ahead of Step 1 shifts active step to Step 2.
    service
        .move_in_list(step_tbl, step2_id, step1_id, &props)
        .await?;
    assert_eq!(
        count_reqs(user_d, step2_id, "Notifications", false).await?,
        1,
        "moving Step 2 to position 1 must claim Step 2's approver Dan"
    );

    // 4. on_delete_success: deleting Step 2 returns active step to Step 1 (now isFinal=true).
    service
        .delete_by(
            step_tbl,
            DeleteBy::new(obj(json!({ "_id": step2_id.to_string() })), props.clone()),
        )
        .await?;
    assert_eq!(count_reqs(user_b, step1_id, "Chat", true).await?, 1);
    assert_eq!(count_reqs(user_d, step1_id, "Chat", true).await?, 1);

    // 5. TeamMember change reconciler: Carol accepts team invitation -> Carol gets claimed on Step 1!
    sqlx::query(r#"UPDATE "TeamMember" SET "hasAcceptedInvitation" = TRUE WHERE "_id" = $1"#)
        .bind(carol_member_id)
        .execute(&pool)
        .await?;
    let outcome = reconcile_waiting_public_notes_for_team_change(&pool, &[project_id]).await;
    assert_eq!(outcome.notes_followed_up, 1);
    assert_eq!(outcome.approval_requests_claimed, 2);
    assert_eq!(
        count_reqs(user_c, step1_id, "Notifications", false).await?,
        1
    );
    assert_eq!(count_reqs(user_c, step1_id, "Chat", true).await?, 1);

    // Background coalesced API also settles cleanly with zero duplicate claims.
    PublicNoteApproverChanges::after_team_members_changed(pool.clone(), vec![project_id]);
    PublicNoteApproverChanges::settle().await;
    assert_eq!(
        count_reqs(user_c, step1_id, "Notifications", false).await?,
        1
    );
    Ok(())
}

// ============================================================================
// A5-T2-18: ReminderRuleHooks::on_move_in_list_success refreshes open records
// ============================================================================

#[tokio::test]
async fn a5_t2_18_reminder_rule_move_in_list_refreshes_open_records_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = build_service(&pool, None, None)?;
    let project_id = seed_project(&pool, "Reminder Move").await?;
    let user_id = seed_user(&pool, "rem-a5@example.test", "Rem").await?;
    let (inc_open, _, inc_sev) = seed_incident_basics(&pool, project_id).await?;
    let props = owner_props(user_id, project_id);

    // Seed an open incident.
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
            "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix",
            "enableReminders", "declaredAt", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Open Inc', 'open-inc', $3, $4, 1, 'INC-1', TRUE, NOW(), NOW(), NOW())"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(inc_open)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    let rule_tbl = tbl("IncidentReminderRule")?;
    let slow_rule = id_of(
        &service
            .create_with(
                rule_tbl,
                CreateBy::new(
                    obj(json!({
                        "projectId": project_id.to_string(),
                        "name": "Every 120m",
                        "order": 1,
                        "isEnabled": true,
                        "reminderIntervalInMinutes": 120,
                        "stopRemindersOnState": "Resolved",
                    })),
                    props.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let fast_rule = id_of(
        &service
            .create_with(
                rule_tbl,
                CreateBy::new(
                    obj(json!({
                        "projectId": project_id.to_string(),
                        "name": "Every 10m",
                        "order": 2,
                        "isEnabled": true,
                        "reminderIntervalInMinutes": 10,
                        "stopRemindersOnState": "Resolved",
                    })),
                    props.clone(),
                ),
            )
            .await?
            .record,
    )?;

    let before_at: DateTime<Utc> = sqlx::query_scalar(
        r#"SELECT "nextReminderNotificationAt" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        before_at > Utc::now() + Duration::minutes(90),
        "before move, incident should match slow 120m rule: {before_at}"
    );

    // Move fast_rule ahead of slow_rule via move_in_list: open incident must reschedule to ~10m!
    service
        .move_in_list(rule_tbl, fast_rule, slow_rule, &props)
        .await?;
    let after_at: DateTime<Utc> = sqlx::query_scalar(
        r#"SELECT "nextReminderNotificationAt" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        after_at < Utc::now() + Duration::minutes(30),
        "after moving 10m rule first, incident must reschedule to ~10m, got {after_at}"
    );

    // Also verify AlertReminderRule::on_move_in_list_success refreshes open alerts!
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState"
           ("_id", "version", "projectId", "name", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Triggered', '#ff0000', 1, TRUE)"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'high-rem', '#ff8800', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert"
           ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId",
            "alertNumber", "alertNumberWithPrefix", "enableReminders", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Open Alert', $3, $4, 1, 'ALT-1', TRUE, NOW(), NOW())"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;
    let alert_rule_tbl = tbl("AlertReminderRule")?;
    let alert_slow = id_of(
        &service
            .create_with(
                alert_rule_tbl,
                CreateBy::new(
                    obj(json!({
                        "projectId": project_id.to_string(),
                        "name": "Alert 120m",
                        "order": 1,
                        "isEnabled": true,
                        "reminderIntervalInMinutes": 120,
                        "stopRemindersOnState": "Resolved",
                    })),
                    props.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let alert_fast = id_of(
        &service
            .create_with(
                alert_rule_tbl,
                CreateBy::new(
                    obj(json!({
                        "projectId": project_id.to_string(),
                        "name": "Alert 10m",
                        "order": 2,
                        "isEnabled": true,
                        "reminderIntervalInMinutes": 10,
                        "stopRemindersOnState": "Resolved",
                    })),
                    props.clone(),
                ),
            )
            .await?
            .record,
    )?;
    service
        .move_in_list(alert_rule_tbl, alert_fast, alert_slow, &props)
        .await?;
    let alert_after: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "nextReminderNotificationAt" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        alert_after < Utc::now() + Duration::minutes(30),
        "after moving 10m alert rule first, alert must reschedule to ~10m, got {alert_after}"
    );

    // Also verify ScheduledMaintenanceReminderRule::on_move_in_list_success refreshes open events!
    let sm_state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState"
           ("_id", "version", "projectId", "name", "slug", "color", "order", "isOngoingState")
           VALUES ($1, 1, $2, 'Ongoing', 'ongoing', '#ffaa00', 2, TRUE)"#,
    )
    .bind(sm_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let sm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
           ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId",
            "scheduledMaintenanceNumber", "scheduledMaintenanceNumberWithPrefix",
            "startsAt", "endsAt", "enableReminders", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'DB Upgrade', 'db-upg', $3, 1, 'SM-1',
                   NOW() - INTERVAL '5 minutes', NOW() + INTERVAL '2 hours', TRUE, NOW(), NOW())"#,
    )
    .bind(sm_id)
    .bind(project_id)
    .bind(sm_state)
    .execute(&pool)
    .await?;
    let sm_rule_tbl = tbl("ScheduledMaintenanceReminderRule")?;
    let sm_slow = id_of(
        &service
            .create_with(
                sm_rule_tbl,
                CreateBy::new(
                    obj(json!({
                        "projectId": project_id.to_string(),
                        "name": "Maint 120m",
                        "order": 1,
                        "isEnabled": true,
                        "reminderIntervalInMinutes": 120,
                        "stopRemindersOnState": "Ended",
                        "remindWhileScheduled": false,
                    })),
                    props.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let sm_fast = id_of(
        &service
            .create_with(
                sm_rule_tbl,
                CreateBy::new(
                    obj(json!({
                        "projectId": project_id.to_string(),
                        "name": "Maint 10m",
                        "order": 2,
                        "isEnabled": true,
                        "reminderIntervalInMinutes": 10,
                        "stopRemindersOnState": "Ended",
                        "remindWhileScheduled": false,
                    })),
                    props.clone(),
                ),
            )
            .await?
            .record,
    )?;
    service
        .move_in_list(sm_rule_tbl, sm_fast, sm_slow, &props)
        .await?;
    let sm_after: DateTime<Utc> = sqlx::query_scalar(
        r#"SELECT "nextReminderNotificationAt" FROM "ScheduledMaintenance" WHERE "_id" = $1"#,
    )
    .bind(sm_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        sm_after < Utc::now() + Duration::minutes(30),
        "after moving 10m maintenance rule first, event must reschedule to ~10m, got {sm_after}"
    );
    Ok(())
}

// ============================================================================
// A5-T2-21: HolidayCalendar delete roster refresh & EscalationRule cache invalidation
// ============================================================================

#[tokio::test]
async fn a5_t2_21_holiday_calendar_delete_and_escalation_rule_cache_invalidation_pg() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(128));
    let service = build_service(&pool, Some(Arc::clone(&cache)), None)?;
    let project_id = seed_project(&pool, "Holiday & Cache").await?;
    let user_id = seed_user(&pool, "oncall-a5@example.test", "OnCall").await?;
    let props = owner_props(user_id, project_id);
    let root = InteractionProps::root();

    // Part 1: HolidayCalendar delete refreshes attached schedule rosters (soft & hard delete).
    let cal_tbl = tbl("HolidayCalendar")?;
    let cal_soft = id_of(
        &service
            .create_with(
                cal_tbl,
                CreateBy::new(
                    obj(json!({ "projectId": project_id.to_string(), "name": "US Holidays" })),
                    props.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let cal_hard = id_of(
        &service
            .create_with(
                cal_tbl,
                CreateBy::new(
                    obj(json!({ "projectId": project_id.to_string(), "name": "EU Holidays" })),
                    props.clone(),
                ),
            )
            .await?
            .record,
    )?;

    let sched_soft = Uuid::new_v4();
    let sched_hard = Uuid::new_v4();
    for (sid, name, slug, cal_id) in [
        (sched_soft, "US Roster", "us-roster", cal_soft),
        (sched_hard, "EU Roster", "eu-roster", cal_hard),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicySchedule"
               ("_id", "version", "projectId", "name", "slug", "shiftConfigVersion",
                "rosterRefreshDueAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 1, NULL, NOW(), NOW())"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayer"
               ("_id", "version", "projectId", "onCallDutyPolicyScheduleId", "holidayCalendarId",
                "name", "order", "startsAt", "handOffTime", "rotation", "restrictionTimes",
                "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Layer 1', 1, NOW(), NOW(), '{}'::jsonb, '{}'::jsonb, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(sid)
        .bind(cal_id)
        .execute(&pool)
        .await?;
    }

    service
        .delete_by(
            cal_tbl,
            DeleteBy::new(obj(json!({ "_id": cal_soft.to_string() })), props.clone()),
        )
        .await?;
    service
        .hard_delete_by(
            cal_tbl,
            DeleteBy::new(obj(json!({ "_id": cal_hard.to_string() })), root.clone()),
        )
        .await?;

    for (label, sid) in [("soft-delete", sched_soft), ("hard-delete", sched_hard)] {
        let (due_at, shift_ver): (Option<DateTime<Utc>>, Option<i32>) = sqlx::query_as(
            r#"SELECT "rosterRefreshDueAt", "shiftConfigVersion"
               FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
        )
        .bind(sid)
        .fetch_one(&pool)
        .await?;
        assert!(
            due_at.is_some(),
            "{label} HolidayCalendar must set rosterRefreshDueAt on attached schedule"
        );
        assert_eq!(
            shift_ver,
            Some(2),
            "{label} HolidayCalendar must increment shiftConfigVersion"
        );
    }

    // Part 2: EscalationRuleHooks invalidates OnDutyPoliciesCache on update and move_in_list.
    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Primary Policy', 'primary-pol', NOW(), NOW())"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let esc_tbl = tbl("OnCallDutyPolicyEscalationRule")?;
    let esc1 = id_of(
        &service
            .create_with(
                esc_tbl,
                CreateBy::new(
                    obj(json!({
                        "projectId": project_id.to_string(),
                        "onCallDutyPolicyId": policy_id.to_string(),
                        "name": "Level 1",
                        "order": 1,
                    })),
                    props.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let esc2 = id_of(
        &service
            .create_with(
                esc_tbl,
                CreateBy::new(
                    obj(json!({
                        "projectId": project_id.to_string(),
                        "onCallDutyPolicyId": policy_id.to_string(),
                        "name": "Level 2",
                        "order": 2,
                    })),
                    props.clone(),
                ),
            )
            .await?
            .record,
    )?;

    let cache_key = format!(
        "{ON_DUTY_POLICIES_CACHE_NAMESPACE}-{}",
        project_id.to_string().to_ascii_lowercase()
    );
    let before_update = cache.get(&cache_key).await?;

    service
        .update_by(
            esc_tbl,
            UpdateBy::by_id(
                esc1,
                obj(json!({ "name": "Level 1 Renamed" })),
                props.clone(),
            ),
        )
        .await?;
    let after_update = cache.get(&cache_key).await?;
    assert!(
        after_update.is_some() && after_update != before_update,
        "EscalationRule update must bump OnDutyPoliciesCache generation token"
    );

    service.move_in_list(esc_tbl, esc2, esc1, &props).await?;
    let after_move = cache.get(&cache_key).await?;
    assert!(
        after_move.is_some() && after_move != after_update,
        "EscalationRule move_in_list must bump OnDutyPoliciesCache generation token"
    );
    Ok(())
}

// ============================================================================
// A5-T2-22: PostmortemActionItemHooks delete writes IncidentFeed entry
// ============================================================================

#[tokio::test]
async fn a5_t2_22_postmortem_action_item_delete_records_incident_feed_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = build_service(&pool, None, None)?;
    let project_id = seed_project(&pool, "Action Item Delete").await?;
    let user_id = seed_user(&pool, "del-a5@example.test", "Del").await?;
    let (created_state, _, inc_sev) = seed_incident_basics(&pool, project_id).await?;
    let props = owner_props(user_id, project_id);

    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
            "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix",
            "declaredAt", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Cache Failure', 'cache-fail', $3, $4, 1, 'INC-1', NOW(), NOW(), NOW())"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(created_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    let item_tbl = tbl("IncidentPostmortemActionItem")?;
    let item_id = id_of(
        &service
            .create_with(
                item_tbl,
                CreateBy::new(
                    obj(json!({
                        "projectId": project_id.to_string(),
                        "incidentId": inc_id.to_string(),
                        "title": "Rotate database credentials",
                        "status": "Open",
                    })),
                    props.clone(),
                ),
            )
            .await?
            .record,
    )?;

    service
        .delete_by(
            item_tbl,
            DeleteBy::new(obj(json!({ "_id": item_id.to_string() })), props),
        )
        .await?;

    let feeds: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown"
           FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'PostmortemNote' AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_all(&pool)
    .await?;
    assert!(
        feeds
            .iter()
            .any(|md| md == "🗑️ Deleted the action item **Rotate database credentials**."),
        "expected deletion IncidentFeed entry, got {feeds:?}"
    );
    Ok(())
}

// ============================================================================
// A5-T3-06: External Incident.postmortemNote callback & collab write-back skip
// ============================================================================

#[tokio::test]
async fn a5_t3_06_external_postmortem_note_callback_and_collab_writeback_suppression_pg(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let recorded: Arc<Mutex<Vec<(String, String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded_cb = Arc::clone(&recorded);
    let callback: PostmortemExternalNoteChangeCallback =
        Arc::new(move |project_id, incident_id, note| {
            let recorded_cb = Arc::clone(&recorded_cb);
            Box::pin(async move {
                recorded_cb.lock().push((project_id, incident_id, note));
            })
        });

    let service = build_service(&pool, None, Some(callback))?;
    let project_id = seed_project(&pool, "Collab Postmortem").await?;
    let user_id = seed_user(&pool, "writer-a5@example.test", "Writer").await?;
    let (created_state, _, inc_sev) = seed_incident_basics(&pool, project_id).await?;
    let props = owner_props(user_id, project_id);

    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
            "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix",
            "declaredAt", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Edge Outage', 'edge-out', $3, $4, 1, 'INC-1', NOW(), NOW(), NOW())"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(created_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    let inc_tbl = tbl("Incident")?;

    // 1. External API write -> fires callback once with (project_id, incident_id, raw_note).
    service
        .update_by(
            inc_tbl,
            UpdateBy::by_id(
                inc_id,
                obj(json!({ "postmortemNote": "## Root Cause\nPool exhausted" })),
                props.clone(),
            ),
        )
        .await?;
    assert_eq!(
        *recorded.lock(),
        vec![(
            project_id.to_string(),
            inc_id.to_string(),
            "## Root Cause\nPool exhausted".to_string()
        )]
    );

    // 2. Writing the same text with CRLF line endings -> no change, does NOT fire callback.
    service
        .update_by(
            inc_tbl,
            UpdateBy::by_id(
                inc_id,
                obj(json!({ "postmortemNote": "## Root Cause\r\nPool exhausted\r\n" })),
                props.clone(),
            ),
        )
        .await?;
    assert_eq!(recorded.lock().len(), 1);

    // 3. Collaborative editor write-back with misc_data_props["postmortemCollabWriteback"] = true
    //    MUST NOT fire the external callback (prevents Yjs echo loops).
    let mut collab_update = UpdateBy::by_id(
        inc_id,
        obj(json!({ "postmortemNote": "## Root Cause\nEdited in live collab Yjs editor" })),
        props.clone(),
    );
    collab_update.misc_data_props.insert(
        POSTMORTEM_COLLAB_WRITEBACK_KEY.to_string(),
        Value::Bool(true),
    );
    service.update_by(inc_tbl, collab_update).await?;
    assert_eq!(
        recorded.lock().len(),
        1,
        "collaborative write-back must NOT echo back to external postmortem callback"
    );

    // 4. Subsequent external edit (e.g. AI/Workflow) fires callback with the new note.
    service
        .update_by(
            inc_tbl,
            UpdateBy::by_id(
                inc_id,
                obj(json!({ "postmortemNote": "## Root Cause\nUpdated via Workflow" })),
                props,
            ),
        )
        .await?;
    assert_eq!(
        recorded.lock().last().cloned(),
        Some((
            project_id.to_string(),
            inc_id.to_string(),
            "## Root Cause\nUpdated via Workflow".to_string()
        ))
    );
    Ok(())
}
