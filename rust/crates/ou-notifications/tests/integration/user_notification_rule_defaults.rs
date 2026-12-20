//! Integration tests over a real PostgreSQL database for the unified port of
//! Node's `UserNotificationRuleService.addDefaultNotificationRulesForVerifiedMethod`
//! (#14801): every verified channel kind, `Project.defaultPagingLadder` (waits,
//! Push sound/repeat settings, channels left out, no default ladder, custom
//! channels ignoring the ladder), `PgService` vs direct SQL writes, and
//! re-verification adding nothing while preserving existing rules.

use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::user_notification_rule_defaults::{
    add_default_notification_rules_for_verified_method,
    add_default_notification_rules_for_verified_method_with_options, DefaultLadderSource,
    VerifiedNotificationMethod,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const INCIDENT_RULE: &str = "When incident on-call policy is executed";
const ALERT_RULE: &str = "When alert on-call policy is executed";
const ALERT_EPISODE_RULE: &str = "When alert episode on-call policy is executed";
const INCIDENT_EPISODE_RULE: &str = "When incident episode on-call policy is executed";
const ON_CALL_RULE: &str = "When user goes on call";
const OFF_CALL_RULE: &str = "When user goes off call";

fn pg_service(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
}

async fn insert_project(pool: &PgPool, ladder: Option<Value>) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "defaultPagingLadder")
           VALUES ($1, 1, 'Acme', $2, $3)"#,
    )
    .bind(id)
    .bind(format!("p-{}", id.simple()))
    .bind(ladder)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_user(pool: &PgPool, project_id: Uuid) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $3)"#)
        .bind(id)
        .bind(format!("{}@defaults.test", id.simple()))
        .bind(format!("u-{}", id.simple()))
        .execute(pool)
        .await?;
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'On-Call', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("t-{}", team_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_severity(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let sql = format!(
        r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, $3, $3, '#ff0000', 1)"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(project_id)
        .bind(format!("s-{}", id.simple()))
        .execute(pool)
        .await?;
    Ok(id)
}

/// Inserts a verified row for each of the 11 notification methods.
async fn seed_all_methods(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<Vec<VerifiedNotificationMethod>, sqlx::Error> {
    let email = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "isVerified", "verificationCode")
           VALUES ($1, 1, $2, $3, 'oncall@example.com', true, 'code')"#,
    )
    .bind(email)
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    let sms = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserSMS" ("_id", "version", "projectId", "userId", "phone", "isVerified", "verificationCode")
           VALUES ($1, 1, $2, $3, '+15551234567', true, 'code')"#,
    )
    .bind(sms)
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    let call = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserCall" ("_id", "version", "projectId", "userId", "phone", "isVerified", "verificationCode")
           VALUES ($1, 1, $2, $3, '+15551234567', true, 'code')"#,
    )
    .bind(call)
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    let whatsapp = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserWhatsApp" ("_id", "version", "projectId", "userId", "phone", "isVerified", "verificationCode")
           VALUES ($1, 1, $2, $3, '+15551234567', true, 'code')"#,
    )
    .bind(whatsapp)
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    let telegram = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserTelegram" ("_id", "version", "projectId", "userId", "isVerified", "verificationCode")
           VALUES ($1, 1, $2, $3, true, 'code')"#,
    )
    .bind(telegram)
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    let push = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserPush" ("_id", "version", "projectId", "userId", "deviceToken", "deviceType", "isVerified")
           VALUES ($1, 1, $2, $3, 'tok-1', 'Web', true)"#,
    )
    .bind(push)
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    let slack = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserSlack" ("_id", "version", "projectId", "userId", "isVerified")
           VALUES ($1, 1, $2, $3, true)"#,
    )
    .bind(slack)
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    let teams = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserMicrosoftTeams" ("_id", "version", "projectId", "userId", "isVerified")
           VALUES ($1, 1, $2, $3, true)"#,
    )
    .bind(teams)
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    let mattermost = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserMattermost" ("_id", "version", "projectId", "userId", "isVerified")
           VALUES ($1, 1, $2, $3, true)"#,
    )
    .bind(mattermost)
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    let webhook = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserWebhook" ("_id", "version", "projectId", "userId", "name", "webhookUrl")
           VALUES ($1, 1, $2, $3, 'Pager hook', 'https://hooks.example.com/page')"#,
    )
    .bind(webhook)
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    let custom = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel"
           ("_id", "version", "name", "secret", "webhookUrl", "isEnabled", "pageEveryoneByDefault")
           VALUES ($1, 1, 'Ops Pager', $2, 'https://pager.example.com/hook', true, true)"#,
    )
    .bind(custom)
    .bind("a".repeat(64))
    .execute(pool)
    .await?;

    Ok(vec![
        VerifiedNotificationMethod::Email(email),
        VerifiedNotificationMethod::Sms(sms),
        VerifiedNotificationMethod::Call(call),
        VerifiedNotificationMethod::WhatsApp(whatsapp),
        VerifiedNotificationMethod::Telegram(telegram),
        VerifiedNotificationMethod::Push(push),
        VerifiedNotificationMethod::Slack(slack),
        VerifiedNotificationMethod::MicrosoftTeams(teams),
        VerifiedNotificationMethod::Mattermost(mattermost),
        VerifiedNotificationMethod::Webhook(webhook),
        VerifiedNotificationMethod::CustomChannel(custom),
    ])
}

/// `(ruleType, incidentSeverityId, alertSeverityId, notifyAfterMinutes, pushNotificationLevel, repeatEveryMinutes, createdByActorType)`
type RuleRow = (
    String,
    Option<Uuid>,
    Option<Uuid>,
    i32,
    String,
    i32,
    Option<String>,
);

async fn rules_for(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    method: VerifiedNotificationMethod,
) -> Result<Vec<RuleRow>, sqlx::Error> {
    let sql = format!(
        r#"SELECT "ruleType", "incidentSeverityId", "alertSeverityId",
                  "notifyAfterMinutes", "pushNotificationLevel", "repeatEveryMinutes",
                  "createdByActorType"
           FROM "UserNotificationRule"
           WHERE "projectId" = $1 AND "userId" = $2 AND "{}" = $3 AND "deletedAt" IS NULL
           ORDER BY "ruleType", "incidentSeverityId", "alertSeverityId", "notifyAfterMinutes""#,
        method.column()
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(user_id)
        .bind(method.id())
        .fetch_all(pool)
        .await
}

#[tokio::test]
async fn every_channel_kind_gets_immediate_rules_when_project_has_no_ladder_and_reverification_adds_nothing(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = insert_project(&pool, None).await?;
    let user_id = insert_user(&pool, project_id).await?;
    let inc_sev_a = insert_severity(&pool, "IncidentSeverity", project_id).await?;
    let inc_sev_b = insert_severity(&pool, "IncidentSeverity", project_id).await?;
    let alert_sev = insert_severity(&pool, "AlertSeverity", project_id).await?;
    let methods = seed_all_methods(&pool, project_id, user_id).await?;
    let service = pg_service(&pool);

    // 2 incident severities * 2 incident rule types (4) + 1 alert severity * 2 alert rule types (2)
    // + 2 shift rules = 8 rules per method.
    for (idx, method) in methods.into_iter().enumerate() {
        let added = if idx % 2 == 0 {
            add_default_notification_rules_for_verified_method(
                &pool, &service, project_id, user_id, method,
            )
            .await?
        } else {
            add_default_notification_rules_for_verified_method_with_options(
                &pool,
                None,
                project_id,
                user_id,
                method,
                DefaultLadderSource::ReadFromProject,
            )
            .await?
        };
        assert_eq!(added, 8, "method={method:?}");

        let rows = rules_for(&pool, project_id, user_id, method).await?;
        assert_eq!(rows.len(), 8, "method={method:?}");
        assert!(rows.iter().all(|r| r.3 == 0), "all waits are 0: {rows:?}");
        assert!(
            rows.iter().all(|r| r.6.as_deref() == Some("System")),
            "actor type is System: {rows:?}"
        );
        assert!(rows
            .iter()
            .any(|r| r.0 == INCIDENT_RULE && r.1 == Some(inc_sev_a)));
        assert!(rows
            .iter()
            .any(|r| r.0 == INCIDENT_EPISODE_RULE && r.1 == Some(inc_sev_b)));
        assert!(rows
            .iter()
            .any(|r| r.0 == ALERT_RULE && r.2 == Some(alert_sev)));
        assert!(rows
            .iter()
            .any(|r| r.0 == ALERT_EPISODE_RULE && r.2 == Some(alert_sev)));
        assert!(rows
            .iter()
            .any(|r| r.0 == ON_CALL_RULE && r.1.is_none() && r.2.is_none()));
        assert!(rows
            .iter()
            .any(|r| r.0 == OFF_CALL_RULE && r.1.is_none() && r.2.is_none()));

        // Modify one existing rule and re-verify: 0 rules added, customized rule untouched.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "UserNotificationRule" SET "notifyAfterMinutes" = 25
               WHERE "projectId" = $1 AND "userId" = $2 AND "{}" = $3
                 AND "ruleType" = $4 AND "incidentSeverityId" = $5"#,
            method.column()
        )))
        .bind(project_id)
        .bind(user_id)
        .bind(method.id())
        .bind(INCIDENT_RULE)
        .bind(inc_sev_a)
        .execute(&pool)
        .await?;

        let added_again = add_default_notification_rules_for_verified_method_with_options(
            &pool,
            Some(&service),
            project_id,
            user_id,
            method,
            DefaultLadderSource::ReadFromProject,
        )
        .await?;
        assert_eq!(added_again, 0, "re-verification adds nothing: {method:?}");

        let rows_after = rules_for(&pool, project_id, user_id, method).await?;
        assert_eq!(rows_after.len(), 8);
        assert!(rows_after
            .iter()
            .any(|r| r.0 == INCIDENT_RULE && r.1 == Some(inc_sev_a) && r.3 == 25));
    }
    Ok(())
}

#[tokio::test]
async fn project_default_ladder_sets_waits_and_push_options_omits_unlisted_channels_and_never_filters_custom_channels(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let ladder = json!([
        { "channel": "Push", "notifyAfterMinutes": 0, "pushNotificationLevel": "Standard", "repeatEveryMinutes": 5 },
        { "channel": "Push", "notifyAfterMinutes": 10 },
        { "channel": "SMS", "notifyAfterMinutes": 5 },
        { "channel": "SMS", "notifyAfterMinutes": 15 }
    ]);
    let project_id = insert_project(&pool, Some(ladder.clone())).await?;
    let user_id = insert_user(&pool, project_id).await?;
    let inc_sev = insert_severity(&pool, "IncidentSeverity", project_id).await?;
    let alert_sev = insert_severity(&pool, "AlertSeverity", project_id).await?;
    let methods = seed_all_methods(&pool, project_id, user_id).await?;
    let service = pg_service(&pool);

    let find_method = |pred: fn(&VerifiedNotificationMethod) -> bool| {
        methods
            .iter()
            .copied()
            .find(pred)
            .ok_or("seeded method missing")
    };
    let push = find_method(|m| matches!(m, VerifiedNotificationMethod::Push(_)))?;
    let sms = find_method(|m| matches!(m, VerifiedNotificationMethod::Sms(_)))?;
    let email = find_method(|m| matches!(m, VerifiedNotificationMethod::Email(_)))?;
    let custom = find_method(|m| matches!(m, VerifiedNotificationMethod::CustomChannel(_)))?;

    // Push has 2 steps in the ladder: 4 severity-scoped rule types * 2 steps + 2 shift rules = 10.
    let push_added = add_default_notification_rules_for_verified_method(
        &pool, &service, project_id, user_id, push,
    )
    .await?;
    assert_eq!(push_added, 10);
    let push_rows = rules_for(&pool, project_id, user_id, push).await?;
    let inc_push: Vec<(i32, &str, i32)> = push_rows
        .iter()
        .filter(|r| r.0 == INCIDENT_RULE && r.1 == Some(inc_sev))
        .map(|r| (r.3, r.4.as_str(), r.5))
        .collect();
    assert_eq!(inc_push, vec![(0, "Standard", 5), (10, "Critical", 0)]);

    // SMS uses caller-provided ladder via direct SQL (as channels.rs does): 2 steps * 4 + 2 = 10.
    let sms_added = add_default_notification_rules_for_verified_method_with_options(
        &pool,
        None,
        project_id,
        user_id,
        sms,
        DefaultLadderSource::Provided(Some(&ladder)),
    )
    .await?;
    assert_eq!(sms_added, 10);
    let sms_rows = rules_for(&pool, project_id, user_id, sms).await?;
    let alert_sms_waits: Vec<i32> = sms_rows
        .iter()
        .filter(|r| r.0 == ALERT_RULE && r.2 == Some(alert_sev))
        .map(|r| r.3)
        .collect();
    assert_eq!(alert_sms_waits, vec![5, 15]);

    // Email is left out of the project's default ladder: 0 severity-scoped rules, still 2 shift rules.
    let email_added = add_default_notification_rules_for_verified_method_with_options(
        &pool,
        None,
        project_id,
        user_id,
        email,
        DefaultLadderSource::Provided(Some(&ladder)),
    )
    .await?;
    assert_eq!(email_added, 2);
    let email_rows = rules_for(&pool, project_id, user_id, email).await?;
    let email_types: Vec<&str> = email_rows.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(email_types, vec![OFF_CALL_RULE, ON_CALL_RULE]);

    // Custom channel ignores the project's default ladder: 4 severity-scoped immediate rules + 2 shift rules = 6.
    let custom_added = add_default_notification_rules_for_verified_method_with_options(
        &pool,
        None,
        project_id,
        user_id,
        custom,
        DefaultLadderSource::ReadFromProject,
    )
    .await?;
    assert_eq!(custom_added, 6);
    let custom_rows = rules_for(&pool, project_id, user_id, custom).await?;
    assert_eq!(custom_rows.len(), 6);
    assert!(custom_rows.iter().all(|r| r.3 == 0));

    // Re-running with ladder adds nothing for any of the four methods.
    for method in [push, sms, email, custom] {
        assert_eq!(
            add_default_notification_rules_for_verified_method_with_options(
                &pool,
                None,
                project_id,
                user_id,
                method,
                DefaultLadderSource::ReadFromProject,
            )
            .await?,
            0,
            "re-run adds nothing for {method:?}"
        );
    }
    Ok(())
}
