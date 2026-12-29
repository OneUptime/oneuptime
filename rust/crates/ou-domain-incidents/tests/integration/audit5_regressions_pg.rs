//! What the fifth round of the audit found in this crate, held over PostgreSQL:
//! - #16809: deleting notification methods takes the on-call rules of those methods alone, and a
//!   webhook method's URL is checked when it is added and when it is changed.
//! - #16815: a webhook, Slack, Microsoft Teams or Mattermost method starts with the on-call rules
//!   a verified email address or phone number starts with.
//! - #16816: the action items a postmortem's note lists are tracked in one go.
//! - #16825: reminder rules put in another order move the next reminder of the open records.
//! - #16828: an escalation rule changed or moved drops the kept answers to who is on duty.
//! - #16829: a deleted action item is said in its incident's feed.
//! - #17325: so is what else is done with one, in words that follow the name of who did it.
//! - #16835: a postmortem note written outside its editor is said in the incident's feed and
//!   merged into the postmortem as people are editing it; what the editor writes back is not,
//!   which only the write's props say.

use crate::incidents_rules_maintenance_pg::work_out_next_reminders;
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
    UserPermission, UserTenantAccessPermission, UserType, WriteSource,
};
use ou_domain_incidents::build_router;
use ou_domain_incidents::hooks::{
    register_model_hooks, IncidentsHookDeps, PostmortemExternalNoteChangeCallback,
    ON_DUTY_POLICIES_CACHE_NAMESPACE,
};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, ManualClock, RecordingNotificationDispatcher,
    UnconfiguredAiDraftProvider, UnconfiguredTranscriptProvider,
};
use ou_model_hooks::feed::{GRAY_500, GREEN_500};
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use ou_notifications::user_notification_rule_defaults::{
    add_default_notification_rules_for_verified_method, VerifiedNotificationMethod,
};
use ou_workers::ExecutorDeps;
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

/// An open incident of the project's, with no postmortem yet.
async fn seed_incident(pool: &PgPool, project_id: Uuid, title: &str) -> TestResult<Uuid> {
    let states: Option<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT state."_id", severity."_id"
           FROM "IncidentState" state JOIN "IncidentSeverity" severity USING ("projectId")
           WHERE state."projectId" = $1 AND state."isCreatedState""#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let (created_state, severity) = match states {
        Some(states) => states,
        None => {
            let (created_state, _, severity) = seed_incident_basics(pool, project_id).await?;
            (created_state, severity)
        }
    };
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
            "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix",
            "declaredAt", "createdAt", "updatedAt")
           SELECT $1, 1, $2, $3, 'incident-' || $1::text, $4, $5, COUNT(*) + 1, 'INC-' || COUNT(*) + 1,
                  NOW(), NOW(), NOW()
           FROM "Incident" WHERE "projectId" = $2"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(title)
    .bind(created_state)
    .bind(severity)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The incident's feed: what each entry says, who did it, and its colour.
async fn feed_entries(
    pool: &PgPool,
    incident_id: Uuid,
) -> TestResult<Vec<(String, Option<Uuid>, String)>> {
    let entries: Vec<(String, Option<Uuid>, Value)> = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "userId", to_jsonb("displayColor") FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#,
    )
    .bind(incident_id)
    .fetch_all(pool)
    .await?;
    Ok(entries
        .into_iter()
        .map(|(said, user_id, color)| {
            let color = color.as_str().unwrap_or_default().to_string();
            (said, user_id, color)
        })
        .collect())
}

// ============================================================================
// #16809: the rules of a deleted notification method, and a webhook's URL
// ============================================================================

/// A verified email of a person's, and a rule that pages them by it.
async fn seed_email_with_rule(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    severity: Uuid,
    email: &str,
) -> TestResult<(Uuid, Uuid)> {
    let (email_id, rule_id) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "UserEmail"
           ("_id", "version", "projectId", "userId", "email", "isVerified", "verificationCode", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, TRUE, '', NOW(), NOW())"#,
    )
    .bind(email_id)
    .bind(project_id)
    .bind(user_id)
    .bind(email)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule"
           ("_id", "version", "projectId", "userId", "userEmailId", "incidentSeverityId",
            "ruleType", "notifyAfterMinutes", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, 'When incident on-call policy is executed', 0, NOW(), NOW())"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .bind(user_id)
    .bind(email_id)
    .bind(severity)
    .execute(pool)
    .await?;
    Ok((email_id, rule_id))
}

/// Which of `ids` are still in `table`.
async fn still_there(pool: &PgPool, table: &str, ids: &[Uuid]) -> TestResult<Vec<Uuid>> {
    let mut found: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "{table}" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#
    )))
    .bind(ids)
    .fetch_all(pool)
    .await?;
    found.sort_by_key(|id| ids.iter().position(|named| named == id));
    Ok(found)
}

#[tokio::test]
async fn deleting_notification_methods_removes_the_rules_of_those_methods_alone_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = build_service(&pool, None, None)?;
    let project_id = seed_project(&pool, "Method Isolation").await?;
    let alice = seed_user(&pool, "alice-a5@example.test", "Alice").await?;
    let bob = seed_user(&pool, "bob-a5@example.test", "Bob").await?;
    let (_, _, severity) = seed_incident_basics(&pool, project_id).await?;
    let emails = tbl("UserEmail")?;
    let seed = |user_id: Uuid, email: &'static str| {
        let pool = pool.clone();
        async move { seed_email_with_rule(&pool, project_id, user_id, severity, email).await }
    };
    let (alice_1, alice_rule_1) = seed(alice, "alice1@example.test").await?;
    let (alice_2, alice_rule_2) = seed(alice, "alice2@example.test").await?;
    let (bob_1, bob_rule_1) = seed(bob, "bob1@example.test").await?;
    let (bob_2, bob_rule_2) = seed(bob, "bob2@example.test").await?;
    let methods = [alice_1, alice_2, bob_1, bob_2];
    let rules = [alice_rule_1, alice_rule_2, bob_rule_1, bob_rule_2];
    let of_the_project = || obj(json!({ "projectId": project_id.to_string() }));

    // Everything of the project that Alice may delete is her own two emails: the delete names no
    // `_id`, and the hook must not read more than the delete removes.
    let mut hers = DeleteBy::new(
        of_the_project(),
        props_with_permissions(
            alice,
            project_id,
            vec![UserPermission::allow("ProjectMember")],
        ),
    );
    hers.limit = 100;
    assert_eq!(service.delete_by(emails, hers).await?, 2);
    assert_eq!(
        still_there(&pool, "UserEmail", &methods).await?,
        [bob_1, bob_2]
    );
    assert_eq!(
        still_there(&pool, "UserNotificationRule", &rules).await?,
        [bob_rule_1, bob_rule_2]
    );

    // A delete of one row of many (`limit`) takes the rules of that one.
    let mut one = DeleteBy::new(of_the_project(), InteractionProps::root());
    one.limit = 1;
    assert_eq!(service.delete_by(emails, one).await?, 1);
    let left = still_there(&pool, "UserEmail", &methods).await?;
    assert_eq!(left.len(), 1, "{left:?}");
    let rule_of_the_one_left = if left == [bob_1] {
        bob_rule_1
    } else {
        bob_rule_2
    };
    assert_eq!(
        still_there(&pool, "UserNotificationRule", &rules).await?,
        [rule_of_the_one_left]
    );
    Ok(())
}

#[tokio::test]
async fn rules_that_cannot_be_removed_keep_the_notification_method_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = build_service(&pool, None, None)?;
    let project_id = seed_project(&pool, "Method Kept").await?;
    let user_id = seed_user(&pool, "kept-a5@example.test", "Kept").await?;
    let (_, _, severity) = seed_incident_basics(&pool, project_id).await?;
    let (email, rule) =
        seed_email_with_rule(&pool, project_id, user_id, severity, "kept@example.test").await?;
    // Refuses a delete of a rule itself, and lets one the foreign key makes through.
    sqlx::raw_sql(
        r#"CREATE FUNCTION refuse_rule_delete() RETURNS trigger AS $$
           BEGIN
             IF pg_trigger_depth() = 1 THEN RAISE EXCEPTION 'rules are locked'; END IF;
             RETURN OLD;
           END $$ LANGUAGE plpgsql;
           CREATE TRIGGER refuse_rule_delete BEFORE DELETE ON "UserNotificationRule"
           FOR EACH ROW EXECUTE FUNCTION refuse_rule_delete();"#,
    )
    .execute(&pool)
    .await?;
    let refused = service
        .delete_by(
            tbl("UserEmail")?,
            DeleteBy::new(
                obj(json!({ "_id": email.to_string() })),
                InteractionProps::root(),
            ),
        )
        .await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(still_there(&pool, "UserEmail", &[email]).await?, [email]);
    assert_eq!(
        still_there(&pool, "UserNotificationRule", &[rule]).await?,
        [rule]
    );
    Ok(())
}

#[tokio::test]
async fn a_webhook_methods_url_is_checked_when_it_is_added_and_when_it_is_changed_pg() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = build_service(&pool, None, None)?;
    let project_id = seed_project(&pool, "Webhook URLs").await?;
    let user_id = seed_user(&pool, "webhook-a5@example.test", "Webhook").await?;
    let webhooks = tbl("UserWebhook")?;
    let add = |url: Value| {
        let service = Arc::clone(&service);
        async move {
            service
                .create(
                    webhooks,
                    obj(json!({
                        "projectId": project_id.to_string(),
                        "userId": user_id.to_string(),
                        "name": "On-call hook",
                        "webhookUrl": url,
                    })),
                    &InteractionProps::root(),
                    Vec::new(),
                )
                .await
        }
    };
    let change = |id: Uuid, url: Value| {
        let service = Arc::clone(&service);
        async move {
            service
                .update_by(
                    webhooks,
                    UpdateBy::by_id(
                        id,
                        obj(json!({ "webhookUrl": url })),
                        InteractionProps::root(),
                    ),
                )
                .await
        }
    };
    // The URLs kept, as their owner reads them back.
    let stored = || {
        let service = Arc::clone(&service);
        async move {
            let found = service
                .find_by(
                    webhooks,
                    obj(json!({ "projectId": project_id.to_string() })),
                    Some(&obj(json!({ "webhookUrl": true }))),
                    None,
                    0,
                    10,
                    &InteractionProps::root(),
                    false,
                )
                .await?;
            Ok::<_, DbError>(
                found
                    .rows
                    .iter()
                    .map(|row| row.get("webhookUrl").cloned().unwrap_or_default())
                    .collect::<Vec<_>>(),
            )
        }
    };

    let refusals = [
        (
            "http://169.254.169.254/latest/meta-data/",
            "Webhook URL points to a private, loopback, or link-local address and is not allowed.",
        ),
        (
            "http://localhost:3000/hook",
            "Webhook URL points to a private, loopback, or link-local address and is not allowed.",
        ),
        (
            "http://10.0.0.5/internal",
            "Webhook URL points to a private network address and is not allowed. Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.",
        ),
        (
            "ftp://93.184.216.34/hook",
            "Webhook URL must use http or https protocol.",
        ),
        (
            "https://",
            "Webhook URL is not a valid URL. Use the full address, such as https://example.com.",
        ),
    ];
    for (url, told) in refusals {
        for sent in [json!(url), json!({ "_type": "URL", "value": url })] {
            let refused = add(sent.clone()).await;
            assert!(
                matches!(&refused, Err(DbError::BadData(why)) if why == told),
                "add {sent}: {refused:?}"
            );
        }
    }
    for missing in [json!(null), json!("")] {
        let refused = add(missing.clone()).await;
        assert!(
            matches!(&refused, Err(DbError::BadData(why)) if why == "Webhook URL is required"),
            "add {missing}: {refused:?}"
        );
    }
    assert!(stored().await?.is_empty());

    let id = id_of(&add(json!("https://93.184.216.34/oncall")).await?.record)?;
    for (url, told) in refusals {
        for sent in [json!(url), json!({ "_type": "URL", "value": url })] {
            let refused = change(id, sent.clone()).await;
            assert!(
                matches!(&refused, Err(DbError::BadData(why)) if why == told),
                "change to {sent}: {refused:?}"
            );
        }
    }
    let refused = change(id, json!(12345)).await;
    assert!(matches!(refused, Err(DbError::BadData(_))), "{refused:?}");
    assert_eq!(
        stored().await?,
        [json!("https://93.184.216.34/oncall")],
        "no refused URL was stored"
    );

    // A public one, sent either way; one without a scheme is an https one.
    for (sent, kept) in [
        (
            json!("https://93.184.216.34/v2"),
            "https://93.184.216.34/v2",
        ),
        (
            json!({ "_type": "URL", "value": "https://93.184.216.34/v3" }),
            "https://93.184.216.34/v3",
        ),
        (
            json!("93.184.216.34:8443/v4"),
            "https://93.184.216.34:8443/v4",
        ),
    ] {
        change(id, sent).await?;
        assert_eq!(stored().await?, [json!(kept)]);
    }
    // A change of something else asks nothing of the URL.
    service
        .update_by(
            webhooks,
            UpdateBy::by_id(
                id,
                obj(json!({ "name": "Renamed" })),
                InteractionProps::root(),
            ),
        )
        .await?;
    assert_eq!(stored().await?, [json!("https://93.184.216.34:8443/v4")]);
    Ok(())
}

// ============================================================================
// #16815: the on-call rules a webhook, Slack, Teams or Mattermost method starts with
// ============================================================================

/// A severity of `table` in the project.
async fn seed_severity(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
    name: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, $3, $4, '#ff8800', 1)"#
    )))
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(id.simple().to_string())
    .execute(pool)
    .await?;
    Ok(id)
}

/// A rule as this test reads one: what it is about, its severity, and its wait in minutes.
type RuleRead = (String, Option<Uuid>, i32);

/// The rules that page by the method, in order.
async fn rules_of(pool: &PgPool, column: &str, method_id: Uuid) -> TestResult<Vec<RuleRead>> {
    let mut rules: Vec<RuleRead> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "ruleType", COALESCE("incidentSeverityId", "alertSeverityId"), "notifyAfterMinutes"
           FROM "UserNotificationRule" WHERE "{column}" = $1 AND "deletedAt" IS NULL"#
    )))
    .bind(method_id)
    .fetch_all(pool)
    .await?;
    rules.sort();
    Ok(rules)
}

#[tokio::test]
async fn a_method_that_needs_no_code_starts_with_the_rules_of_a_verified_one_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = build_service(&pool, None, None)?;
    let project_id = seed_project(&pool, "Rule Defaults").await?;
    let incident_severities = [
        seed_severity(&pool, "IncidentSeverity", project_id, "Critical").await?,
        seed_severity(&pool, "IncidentSeverity", project_id, "Minor").await?,
    ];
    let alert_severities = [seed_severity(&pool, "AlertSeverity", project_id, "High").await?];
    // Another project's severities are none of this one's.
    let elsewhere = seed_project(&pool, "Elsewhere").await?;
    seed_severity(&pool, "IncidentSeverity", elsewhere, "Theirs").await?;
    seed_severity(&pool, "AlertSeverity", elsewhere, "Theirs").await?;

    // A rule in every card at each wait, and the two about the person's own shifts at once.
    let expected = |waits: &[i32]| {
        let mut rules: Vec<RuleRead> = vec![
            ("When user goes on call".to_string(), None, 0),
            ("When user goes off call".to_string(), None, 0),
        ];
        for &wait in waits {
            for (kind, severities) in [
                ("incident", &incident_severities[..]),
                ("alert", &alert_severities[..]),
            ] {
                for &severity in severities {
                    for card in [kind.to_string(), format!("{kind} episode")] {
                        rules.push((
                            format!("When {card} on-call policy is executed"),
                            Some(severity),
                            wait,
                        ));
                    }
                }
            }
        }
        rules.sort();
        rules
    };

    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           ("version", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData")
           SELECT 1, $1, kind, 'ACME', 'bot-token', '{}'::jsonb
           FROM unnest(ARRAY['Slack', 'MicrosoftTeams', 'Mattermost']) AS kind"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    // The four methods that are used as soon as they are added, for somebody new each time.
    let add_all = |email: &'static str| {
        let (pool, service) = (pool.clone(), Arc::clone(&service));
        async move {
            let user_id = seed_user(&pool, email, "Pager").await?;
            seed_team_and_member(&pool, project_id, "Ops", user_id, true).await?;
            let mut added = Vec::new();
            for (table, column, workspace) in [
                ("UserWebhook", "userWebhookId", None),
                ("UserSlack", "userSlackId", Some("Slack")),
                (
                    "UserMicrosoftTeams",
                    "userMicrosoftTeamsId",
                    Some("MicrosoftTeams"),
                ),
                ("UserMattermost", "userMattermostId", Some("Mattermost")),
            ] {
                if let Some(workspace) = workspace {
                    sqlx::query(
                        r#"INSERT INTO "WorkspaceUserAuthToken"
                           ("_id", "version", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken", "miscData")
                           VALUES ($1, 1, $2, $3, $4, 'U1', 'tok', '{"userName":"pager"}'::jsonb)"#,
                    )
                    .bind(Uuid::new_v4())
                    .bind(project_id)
                    .bind(user_id)
                    .bind(workspace)
                    .execute(&pool)
                    .await?;
                }
                let mut method = obj(json!({
                    "projectId": project_id.to_string(),
                    "userId": user_id.to_string(),
                }));
                if table == "UserWebhook" {
                    method.insert("name".to_string(), json!("Ops hook"));
                    method.insert(
                        "webhookUrl".to_string(),
                        json!("https://93.184.216.34/page"),
                    );
                }
                let created = service
                    .create(tbl(table)?, method, &InteractionProps::root(), Vec::new())
                    .await?;
                added.push((column, id_of(&created.record)?));
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((user_id, added))
        }
    };

    // No default ladder: every card pages at once, as by an email whose code was entered.
    let (user_id, added) = add_all("no-ladder-a5@example.test").await?;
    for (column, method_id) in &added {
        assert_eq!(
            rules_of(&pool, column, *method_id).await?,
            expected(&[0]),
            "{column}"
        );
    }
    let (email_id, email_rule) = seed_email_with_rule(
        &pool,
        project_id,
        user_id,
        incident_severities[0],
        "code-entered-a5@example.test",
    )
    .await?;
    sqlx::query(r#"DELETE FROM "UserNotificationRule" WHERE "_id" = $1"#)
        .bind(email_rule)
        .execute(&pool)
        .await?;
    add_default_notification_rules_for_verified_method(
        &pool,
        &service,
        project_id,
        user_id,
        VerifiedNotificationMethod::Email(email_id),
    )
    .await?;
    assert_eq!(
        rules_of(&pool, "userEmailId", email_id).await?,
        expected(&[0])
    );
    // A second time, for the same method, adds none.
    let (_, webhook_id) = added[0];
    assert_eq!(
        add_default_notification_rules_for_verified_method(
            &pool,
            &service,
            project_id,
            user_id,
            VerifiedNotificationMethod::Webhook(webhook_id),
        )
        .await?,
        0
    );
    assert_eq!(
        rules_of(&pool, "userWebhookId", webhook_id).await?,
        expected(&[0])
    );

    // A default ladder: a channel at each wait it names, and one it leaves out in no card.
    sqlx::query(
        r#"UPDATE "Project" SET "defaultPagingLadder" = '[
             {"channel":"Webhook","notifyAfterMinutes":5},
             {"channel":"Webhook","notifyAfterMinutes":15},
             {"channel":"Slack","notifyAfterMinutes":0}
           ]'::jsonb WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let (_, added) = add_all("ladder-a5@example.test").await?;
    for ((column, method_id), waits) in added.iter().zip([&[5, 15][..], &[0], &[], &[]]) {
        assert_eq!(
            rules_of(&pool, column, *method_id).await?,
            expected(waits),
            "{column}"
        );
    }
    Ok(())
}

// ============================================================================
// #16816: the action items a postmortem's note lists
// ============================================================================

/// A person who may create action items, but no more than a person: when an item was closed, and
/// by whom, is not theirs to write.
fn responder(user_id: Uuid, project_id: Uuid, team_id: Uuid) -> Arc<InMemoryAuthResolver> {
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
            permissions: [
                "ProjectUser",
                "ReadProjectIncident",
                "ReadIncidentPostmortemActionItem",
                "CreateIncidentPostmortemActionItem",
            ]
            .map(UserPermission::allow)
            .to_vec(),
            is_sso_sign_in_awaited: false,
        },
        vec![team_id.to_string()],
    );
    resolver
}

/// #16816: tracking a postmortem's action items took the checklists of every section, and nothing
/// but checklists; left the due dates in the titles; and wrote a feed entry for each.
#[tokio::test]
async fn the_action_items_of_a_postmortem_note_are_tracked_in_one_go_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = build_service(&pool, None, None)?;
    let project_id = seed_project(&pool, "Postmortem Track").await?;
    let user_id = seed_user(&pool, "maya@example.test", "Maya").await?;
    let team_id = seed_team_and_member(&pool, project_id, "SRE", user_id, true).await?;
    let incident_id = seed_incident(&pool, project_id, "DB Outage").await?;
    sqlx::query(r#"UPDATE "Incident" SET "postmortemNote" = $2 WHERE "_id" = $1"#)
        .bind(incident_id)
        .bind(
            "\
## Impact Assessment
- **Duration**: 40 minutes
- [ ] Not an action item

## Action Items
- [ ] Alert on pool usage (Owner: @maya, Priority: High, due 2026-11-20)
  - [ ] in every region
- [x] Rotate the signing keys
* Write a *failover* runbook, see [the old one](/docs/failover)
- [X] [Archive the old token](https://tracker.example.com/browse/OPS-12)
- [ ] [Action item 5]

## Lessons Learned
- [ ] Nor is this",
        )
        .execute(&pool)
        .await?;

    let resolver = responder(user_id, project_id, team_id);
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: Some(Uuid::new_v4().to_string()),
        is_master_admin: false,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    })?;
    let state = IncidentsDomainState::new(
        resolver,
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        Arc::new(UnconfiguredAiDraftProvider),
        Arc::new(UnconfiguredTranscriptProvider),
        Arc::new(RecordingNotificationDispatcher::default()),
        SECRET.to_string(),
        Arc::new(ManualClock::new(Utc::now())),
        IncidentsSharedParts::in_process(),
    );
    state.set_record_service(Arc::clone(&service));
    let app = build_router(state);
    let track = || {
        let app = app.clone();
        let request = Request::builder()
            .method(Method::POST)
            .uri("/incident-postmortem-action-item/track-from-postmortem")
            .header("content-type", "application/json")
            .header("tenantid", project_id.to_string())
            .header("authorization", format!("Bearer {jwt}"))
            .body(Body::from(
                json!({ "incidentId": incident_id, "timezone": "Europe/Berlin" }).to_string(),
            ));
        async move {
            let response = app.oneshot(request?).await?;
            let status = response.status();
            let body = response.into_body().collect().await?.to_bytes();
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((
                status,
                serde_json::from_slice::<Value>(&body)?,
            ))
        }
    };

    assert_eq!(
        track().await?,
        (
            StatusCode::OK,
            json!({ "trackedCount": 4, "listedCount": 4 })
        )
    );
    // Title, status, due date, whether it says when it was closed, who closed it, whose it is,
    // how much it matters, where it is tracked.
    type ItemRow = (
        String,
        String,
        Option<DateTime<Utc>>,
        bool,
        Option<Uuid>,
        Option<Uuid>,
        Option<String>,
        Option<String>,
    );
    let items: Vec<ItemRow> = sqlx::query_as(
        r#"SELECT "title", "status", "dueDate", "closedAt" IS NOT NULL, "closedByUserId",
                  "createdByUserId", "priority", "link"
           FROM "IncidentPostmortemActionItem"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#,
    )
    .bind(incident_id)
    .fetch_all(&pool)
    .await?;
    let open = |title: &str, due: Option<DateTime<Utc>>, priority: Option<&str>| {
        (
            title.to_string(),
            "Open".to_string(),
            due,
            false,
            None,
            Some(user_id),
            priority.map(str::to_string),
            None,
        )
    };
    let done = |title: &str, link: Option<&str>| {
        (
            title.to_string(),
            "Done".to_string(),
            None,
            true,
            Some(user_id),
            Some(user_id),
            None,
            link.map(str::to_string),
        )
    };
    assert_eq!(
        items,
        [
            // The start of that day in Berlin.
            open(
                "Alert on pool usage",
                Some("2026-11-19T23:00:00Z".parse::<DateTime<Utc>>()?),
                Some("High")
            ),
            done("Rotate the signing keys", None),
            // The address of a page of this server says nothing to anybody outside it.
            open("Write a failover runbook, see the old one", None, None),
            done(
                "Archive the old token",
                Some("https://tracker.example.com/browse/OPS-12")
            ),
        ]
    );

    // One entry of the feed says so, and tracking them again adds nothing.
    assert_eq!(
        track().await?,
        (
            StatusCode::OK,
            json!({ "trackedCount": 0, "listedCount": 4 })
        )
    );
    assert_eq!(
        feed_entries(&pool, incident_id).await?,
        [(
            "📝 Tracked 4 action items from the postmortem: **Alert on pool usage**; \
             **Rotate the signing keys**; **Write a failover runbook, see the old one** and 1 more."
                .to_string(),
            Some(user_id),
            GRAY_500.to_string(),
        )]
    );
    Ok(())
}

// ============================================================================
// #16825: reminder rules put in another order
// ============================================================================

/// #16825: the first reminder rule that matches a record decides its reminders, so another
/// order has the next reminder of the open ones worked out again, by a job (#19094).
#[tokio::test]
async fn moving_a_reminder_rule_moves_the_next_reminder_of_the_open_records_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = build_service(&pool, None, None)?;
    let cache = Arc::new(LocalCacheBackend::new(128));
    let deps = ExecutorDeps::new(pool.clone(), Arc::clone(&service), cache);
    let project_id = seed_project(&pool, "Reminder Move").await?;
    let user_id = seed_user(&pool, "rem@example.test", "Rem").await?;
    let props = owner_props(user_id, project_id);

    let incident_id = seed_incident(&pool, project_id, "Open incident").await?;
    let (alert_id, event_id) = (Uuid::new_v4(), Uuid::new_v4());
    for (sql, id) in [
        (
            r#"UPDATE "Incident" SET "enableReminders" = TRUE WHERE "_id" = $1 AND "projectId" = $2"#,
            incident_id,
        ),
        (
            r#"WITH state AS (
                   INSERT INTO "AlertState"
                       ("_id", "version", "projectId", "name", "color", "order", "isCreatedState")
                   VALUES (gen_random_uuid(), 1, $2, 'Triggered', '#ff0000', 1, TRUE) RETURNING "_id"
               ), severity AS (
                   INSERT INTO "AlertSeverity"
                       ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES (gen_random_uuid(), 1, $2, 'High', 'high', '#ff8800', 1) RETURNING "_id"
               )
               INSERT INTO "Alert"
                   ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId",
                    "alertNumber", "alertNumberWithPrefix", "enableReminders", "createdAt", "updatedAt")
               SELECT $1, 1, $2, 'Open alert', state."_id", severity."_id", 1, 'ALT-1', TRUE, NOW(), NOW()
               FROM state, severity"#,
            alert_id,
        ),
        (
            r#"WITH state AS (
                   INSERT INTO "ScheduledMaintenanceState"
                       ("_id", "version", "projectId", "name", "slug", "color", "order", "isOngoingState")
                   VALUES (gen_random_uuid(), 1, $2, 'Ongoing', 'ongoing', '#ffaa00', 2, TRUE)
                   RETURNING "_id"
               )
               INSERT INTO "ScheduledMaintenance"
                   ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId",
                    "scheduledMaintenanceNumber", "scheduledMaintenanceNumberWithPrefix",
                    "startsAt", "endsAt", "enableReminders", "createdAt", "updatedAt")
               SELECT $1, 1, $2, 'Ongoing event', 'ongoing-event', state."_id", 1, 'SM-1',
                      NOW() - INTERVAL '5 minutes', NOW() + INTERVAL '2 hours', TRUE, NOW(), NOW()
               FROM state"#,
            event_id,
        ),
    ] {
        sqlx::query(sql)
            .bind(id)
            .bind(project_id)
            .execute(&pool)
            .await?;
    }

    for (rules, stops_on, records, record_id) in [
        ("IncidentReminderRule", "Resolved", "Incident", incident_id),
        ("AlertReminderRule", "Resolved", "Alert", alert_id),
        (
            "ScheduledMaintenanceReminderRule",
            "Completed",
            "ScheduledMaintenance",
            event_id,
        ),
    ] {
        let rules_table = tbl(rules)?;
        let mut rule_ids = Vec::new();
        for (order, minutes) in [(1, 120), (2, 10)] {
            let rule = CreateBy::new(
                obj(json!({
                    "projectId": project_id,
                    "name": format!("Every {minutes} minutes"),
                    "order": order,
                    "isEnabled": true,
                    "reminderIntervalInMinutes": minutes,
                    "stopRemindersOnState": stops_on,
                })),
                props.clone(),
            );
            rule_ids.push(id_of(
                &service.create_with(rules_table, rule).await?.record,
            )?);
        }
        let minutes_left = || async {
            let next: DateTime<Utc> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT "nextReminderNotificationAt" FROM "{records}" WHERE "_id" = $1"#
            )))
            .bind(record_id)
            .fetch_one(&pool)
            .await?;
            Ok::<_, sqlx::Error>((next - Utc::now()).num_minutes())
        };
        assert_eq!(work_out_next_reminders(&deps).await?, 1, "{records}");
        let before = minutes_left().await?;
        assert!((110..=120).contains(&before), "{records}: {before} minutes");

        service
            .move_in_list(rules_table, rule_ids[1], rule_ids[0], &props)
            .await?;
        let before = minutes_left().await?;
        assert!((110..=120).contains(&before), "{records}: {before} minutes");
        assert_eq!(work_out_next_reminders(&deps).await?, 1, "{records}");
        let after = minutes_left().await?;
        assert!((0..=10).contains(&after), "{records}: {after} minutes");
    }
    Ok(())
}

// ============================================================================
// #16828: the kept answers to who is on duty
// ============================================================================

/// #16828: a server that keeps its answers to who is on duty - one of an earlier version on the
/// same cache - works them out again once an escalation rule changes or moves.
#[tokio::test]
async fn an_escalation_rules_change_and_move_drop_the_kept_on_duty_answers_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(128));
    let service = build_service(&pool, Some(Arc::clone(&cache)), None)?;
    let project_id = seed_project(&pool, "On-call").await?;
    let user_id = seed_user(&pool, "oncall@example.test", "OnCall").await?;
    let props = owner_props(user_id, project_id);
    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Primary', 'primary', NOW(), NOW())"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let rules = tbl("OnCallDutyPolicyEscalationRule")?;
    let mut rule_ids = Vec::new();
    for order in [1, 2] {
        let rule = CreateBy::new(
            obj(json!({
                "projectId": project_id,
                "onCallDutyPolicyId": policy_id,
                "name": format!("Level {order}"),
                "order": order,
            })),
            props.clone(),
        );
        rule_ids.push(id_of(&service.create_with(rules, rule).await?.record)?);
    }
    // Answers are kept under the project's generation: a new one leaves the old unread.
    let key = format!("{ON_DUTY_POLICIES_CACHE_NAMESPACE}-{project_id}");
    let created = cache.get(&key).await?;

    // Once by the project's owner, once by the server, which names no project.
    let mut before = created;
    for props in [&props, &InteractionProps::root()] {
        let renamed = obj(json!({ "name": format!("Level one, {}", props.is_root) }));
        service
            .update_by(rules, UpdateBy::by_id(rule_ids[0], renamed, props.clone()))
            .await?;
        let updated = cache.get(&key).await?;
        assert!(updated.is_some() && updated != before, "{updated:?}");
        before = updated;
    }
    service
        .move_in_list(rules, rule_ids[1], rule_ids[0], &props)
        .await?;
    let moved = cache.get(&key).await?;
    assert!(moved.is_some() && moved != before, "{moved:?}");
    Ok(())
}

// ============================================================================
// #16829: deleted action items
// ============================================================================

/// #16829: each action item a delete removes is said in the feed of its own incident, by who
/// deleted it. What its title holds stays text.
#[tokio::test]
async fn deleted_action_items_are_said_in_their_incidents_feeds_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = build_service(&pool, None, None)?;
    let project_id = seed_project(&pool, "Action Item Delete").await?;
    let user_id = seed_user(&pool, "del@example.test", "Del").await?;
    let props = owner_props(user_id, project_id);
    let cache_down = seed_incident(&pool, project_id, "Cache down").await?;
    let pool_full = seed_incident(&pool, project_id, "Pool full").await?;
    let items = tbl("IncidentPostmortemActionItem")?;
    for (incident_id, title) in [
        (cache_down, "Rotate the credentials"),
        (pool_full, "Read [the guide](https://e.test)"),
        (pool_full, "Stays"),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentPostmortemActionItem"
               ("_id", "version", "projectId", "incidentId", "title", "status", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), 1, $1, $2, $3, 'Open', NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(incident_id)
        .bind(title)
        .execute(&pool)
        .await?;
    }

    let two = json!({
        "title": { "_type": "Includes", "value": ["Rotate the credentials", "Read [the guide](https://e.test)"] }
    });
    let deleted = service
        .delete_by(items, DeleteBy::new(obj(two), props))
        .await?;
    assert_eq!(deleted, 2);

    let entry = |title: &str| {
        (
            format!("🗑️ Deleted the action item **{title}**."),
            Some(user_id),
            GRAY_500.to_string(),
        )
    };
    assert_eq!(
        feed_entries(&pool, cache_down).await?,
        [entry("Rotate the credentials")]
    );
    assert_eq!(
        feed_entries(&pool, pool_full).await?,
        [entry("Read \\[the guide\\](https://e.test)")]
    );
    Ok(())
}

// ============================================================================
// #17325: what else is done with an action item
// ============================================================================

/// What is done with an action item is said in the feed of its incident, in a sentence that
/// follows the name of who did it. The names in it are shown as they were typed.
#[tokio::test]
async fn what_is_done_with_an_action_item_is_said_in_its_incidents_feed_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = build_service(&pool, None, None)?;
    let project_id = seed_project(&pool, "Action Items").await?;
    let ana = seed_user(&pool, "ana@example.test", "Ana").await?;
    let ben = seed_user(&pool, "ben@example.test", "Ben _B_ [Ops](https://e.test)").await?;
    let team = seed_team_and_member(&pool, project_id, "Operations", ben, true).await?;
    // Only invited so far: the project does not learn the name of their account.
    let cara = seed_user(&pool, "cara@example.test", "Cara").await?;
    add_team_member(&pool, project_id, team, cara, false).await?;
    let props = owner_props(ana, project_id);
    let incident_id = seed_incident(&pool, project_id, "Checkout is down").await?;
    let monitor_id: Uuid = sqlx::query_scalar(
        r#"WITH status AS (
               INSERT INTO "MonitorStatus"
                   ("version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
               VALUES (1, $1, 'Operational', 'operational', '#2ab57d', 1, true) RETURNING "_id"
           )
           INSERT INTO "Monitor"
               ("version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           SELECT 1, $1, '*API* ![x](https://e.test/x.png)', 'api', 'Manual', "_id" FROM status
           RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let items = tbl("IncidentPostmortemActionItem")?;
    let add = async |more: Value| -> TestResult<Uuid> {
        let mut data = obj(json!({
            "projectId": project_id,
            "incidentId": incident_id,
            "title": "Fix __init__ on *start* ![up](https://e.test/up.png)",
        }));
        data.extend(obj(more));
        id_of(
            &service
                .create(items, data, &props, Vec::new())
                .await?
                .record,
        )
    };
    add(json!({ "ownerUserId": ben })).await?;
    let item = add(json!({})).await?;
    for change in [
        json!({ "ownerUserId": ben }),
        json!({ "ownerUserId": cara }),
        json!({ "ownerUserId": null }),
        json!({ "monitorId": monitor_id }),
        json!({ "status": "Done" }),
        json!({ "status": "WontDo" }),
        json!({ "status": "Open" }),
        // Nothing the feed speaks of.
        json!({ "status": "Open", "monitorId": monitor_id, "description": "Soon" }),
    ] {
        let updated = service
            .update_by(items, UpdateBy::by_id(item, obj(change), props.clone()))
            .await?;
        assert_eq!(updated, 1);
    }

    let title = r"**Fix \_\_init\_\_ on \*start\* !\[up\](https://e.test/up.png)**";
    let ben = r"**Ben \_B\_ \[Ops\](https://e.test)**";
    let mut expected = [
        (format!("📝 Added the action item {title}, owned by {ben}."), GRAY_500),
        (format!("📝 Added the action item {title}."), GRAY_500),
        (format!("👤 Gave the action item {title} to {ben}."), GRAY_500),
        (
            format!("👤 Gave the action item {title} to **someone who hasn't joined the project yet**."),
            GRAY_500,
        ),
        (format!("👤 Took the owner off the action item {title}."), GRAY_500),
        (
            format!(r"📈 Created the monitor **\*API\* !\[x\](https://e.test/x.png)** for the action item {title}."),
            GRAY_500,
        ),
        (format!("✅ Marked the action item {title} done."), GREEN_500),
        (format!("🚫 Decided not to do the action item {title}."), GRAY_500),
        (format!("↩️ Reopened the action item {title}."), GRAY_500),
    ]
    .map(|(said, color)| (said, Some(ana), color.to_string()));
    let mut said = feed_entries(&pool, incident_id).await?;
    expected.sort();
    said.sort();
    assert_eq!(said, expected);
    Ok(())
}

// ============================================================================
// #16835: a postmortem note written outside its editor
// ============================================================================

/// Who the incident's feed says changed its postmortem, and what it says happened to it, in the
/// order it was written.
async fn postmortem_feed(pool: &PgPool, incident_id: Uuid) -> TestResult<Vec<(String, Uuid)>> {
    let entries: Vec<(String, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "userId" FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'PostmortemNote'
             AND "deletedAt" IS NULL
           ORDER BY "createdAt", "postedAt""#,
    )
    .bind(incident_id)
    .fetch_all(pool)
    .await?;
    entries
        .into_iter()
        .map(|(markdown, user_id)| {
            let said = ["updated", "cleared"]
                .into_iter()
                .find(|said| markdown.contains(&format!("Postmortem Note {said} for")))
                .ok_or_else(|| format!("no postmortem entry: {markdown}"))?;
            Ok((said.to_string(), user_id.ok_or("nobody is named")?))
        })
        .collect()
}

/// A write of the incident's postmortem note.
fn note_update(incident_id: Uuid, note: &Value, props: &InteractionProps) -> UpdateBy {
    UpdateBy::by_id(
        incident_id,
        obj(json!({ "postmortemNote": note })),
        props.clone(),
    )
}

#[tokio::test]
async fn a_postmortem_note_written_outside_its_editor_reaches_the_editor_and_the_feed_pg(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (merges, mut merged) = tokio::sync::mpsc::unbounded_channel();
    let callback: PostmortemExternalNoteChangeCallback =
        Arc::new(move |project_id, incident_id, note| {
            let merges = merges.clone();
            Box::pin(async move {
                let _ = merges.send((project_id, incident_id, note));
            })
        });
    let service = build_service(&pool, None, Some(callback))?;
    let project_id = seed_project(&pool, "Postmortem Writes").await?;
    let maya = seed_user(&pool, "maya-postmortem@example.test", "Maya").await?;
    let incident_id = seed_incident(&pool, project_id, "Edge outage").await?;
    let incidents = tbl("Incident")?;
    let hers = owner_props(maya, project_id);
    let merge_of = |note: &str| {
        (
            project_id.to_string(),
            incident_id.to_string(),
            note.to_string(),
        )
    };
    let wait = std::time::Duration::from_secs(20);

    // The API, a template or OneUptime AI writes it: said in the feed, and merged as it was
    // written.
    let first = "## Root cause\r\nThe pool was exhausted.\r\n";
    service
        .update_by(incidents, note_update(incident_id, &json!(first), &hers))
        .await?;
    assert_eq!(
        tokio::time::timeout(wait, merged.recv()).await?,
        Some(merge_of(first))
    );
    assert_eq!(
        postmortem_feed(&pool, incident_id).await?,
        [("updated".to_string(), maya)]
    );

    // The same note again, its lines ended another way: nothing changed.
    let same = json!("\n## Root cause\rThe pool was exhausted.");
    service
        .update_by(incidents, note_update(incident_id, &same, &hers))
        .await?;

    // What the editor writes back, as it does: OneUptime's own write, naming who edited last.
    let mut written_back = InteractionProps::root();
    written_back.tenant_id = Some(project_id.to_string());
    written_back.user_id = Some(maya.to_string());
    written_back.write_source = Some(WriteSource::PostmortemEditor);
    let together = json!("## Root cause\nThe pool was exhausted, twice.");
    let updated = service
        .update_by(
            incidents,
            note_update(incident_id, &together, &written_back),
        )
        .await?;
    assert_eq!(updated, 1);
    assert_eq!(
        postmortem_feed(&pool, incident_id).await?.len(),
        1,
        "a write-back is not said: the editing session says it once, when it closes"
    );

    // A request saying it is one is not: what it sends beside its change is its caller's to
    // write. The next note merged is this one, so neither of the two before it was.
    let mut forged = note_update(incident_id, &json!("Nothing to see here."), &hers);
    forged.misc_data_props = obj(json!({
        "postmortemCollabWriteback": true,
        "writeSource": "PostmortemEditor",
    }));
    service.update_by(incidents, forged).await?;
    assert_eq!(
        tokio::time::timeout(wait, merged.recv()).await?,
        Some(merge_of("Nothing to see here."))
    );
    assert_eq!(postmortem_feed(&pool, incident_id).await?.len(), 2);

    // Cleared elsewhere: the feed says so, and the editor is emptied.
    service
        .update_by(incidents, note_update(incident_id, &Value::Null, &hers))
        .await?;
    assert_eq!(
        tokio::time::timeout(wait, merged.recv()).await?,
        Some(merge_of(""))
    );
    assert_eq!(
        postmortem_feed(&pool, incident_id).await?,
        [
            ("updated".to_string(), maya),
            ("updated".to_string(), maya),
            ("cleared".to_string(), maya)
        ]
    );
    Ok(())
}

#[tokio::test]
async fn merging_a_postmortem_note_into_its_editor_never_holds_the_update_up_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // The postmortem's document is locked - its editor is writing back - so the merge waits.
    let document = Arc::new(tokio::sync::Semaphore::new(0));
    let (merges, mut merged) = tokio::sync::mpsc::unbounded_channel();
    let callback: PostmortemExternalNoteChangeCallback = {
        let document = Arc::clone(&document);
        Arc::new(move |_project_id, _incident_id, note| {
            let (document, merges) = (Arc::clone(&document), merges.clone());
            Box::pin(async move {
                if document.acquire().await.is_ok() {
                    let _ = merges.send(note);
                }
            })
        })
    };
    let service = build_service(&pool, None, Some(callback))?;
    let project_id = seed_project(&pool, "Postmortem Merge Waits").await?;
    let maya = seed_user(&pool, "maya-merge@example.test", "Maya").await?;
    let incident_id = seed_incident(&pool, project_id, "Slow edge").await?;
    let note = json!("## From the API");
    let wait = std::time::Duration::from_secs(20);

    let updated = tokio::time::timeout(
        wait,
        service.update_by(
            tbl("Incident")?,
            note_update(incident_id, &note, &owner_props(maya, project_id)),
        ),
    )
    .await
    .map_err(|_| "the update waited for the merge")??;
    assert_eq!(updated, 1);
    assert!(merged.try_recv().is_err(), "the document is still locked");

    document.add_permits(1);
    assert_eq!(
        tokio::time::timeout(wait, merged.recv()).await?.as_deref(),
        Some("## From the API")
    );
    Ok(())
}
