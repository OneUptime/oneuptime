//! Unit and live PostgreSQL tests covering `setup_actions/ladder.rs`.

use std::sync::Arc;

use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::super::plan_limits::PlanLimits;
use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn user_ctx(
    pool: sqlx::PgPool,
    service: Arc<PgService>,
    project_id: Uuid,
    user_id: Option<Uuid>,
) -> SetupActionContext {
    let props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: user_id.map(|u| u.to_string()),
        is_root: true,
        ..InteractionProps::default()
    };
    SetupActionContext {
        project_id,
        props,
        service,
        pool,
        language: Some("en"),
        planned: Vec::new(),
        billing_enabled: false,
        products: None,
        public_origin: None,
        plan_limits: PlanLimits::default(),
        is_outside_chat: false,
        run_feed: OnCallRunFeedRelay::default(),
        code_tasks: None,
        enterprise_features: None,
    }
}

#[test]
fn covers_all_channel_conversions_ladder_formatting_and_action_metadata() {
    let all_channels = [
        (
            OnCallPageChannel::Call,
            "call",
            "userCallId",
            "phone call",
            "Phone call",
            true,
        ),
        (
            OnCallPageChannel::Sms,
            "sms",
            "userSmsId",
            "SMS",
            "SMS",
            true,
        ),
        (
            OnCallPageChannel::WhatsApp,
            "whatsapp",
            "userWhatsAppId",
            "WhatsApp",
            "WhatsApp",
            true,
        ),
        (
            OnCallPageChannel::Telegram,
            "telegram",
            "userTelegramId",
            "Telegram",
            "Telegram",
            true,
        ),
        (
            OnCallPageChannel::Push,
            "push",
            "userPushId",
            "push notification",
            "Push notification",
            true,
        ),
        (
            OnCallPageChannel::Email,
            "email",
            "userEmailId",
            "email",
            "Email",
            true,
        ),
        (
            OnCallPageChannel::Slack,
            "slack",
            "userSlackId",
            "Slack",
            "Slack",
            true,
        ),
        (
            OnCallPageChannel::MicrosoftTeams,
            "microsoft_teams",
            "userMicrosoftTeamsId",
            "Microsoft Teams",
            "Microsoft Teams",
            true,
        ),
        (
            OnCallPageChannel::Mattermost,
            "mattermost",
            "userMattermostId",
            "Mattermost",
            "Mattermost",
            true,
        ),
        (
            OnCallPageChannel::Webhook,
            "webhook",
            "userWebhookId",
            "webhook",
            "Webhook",
            true,
        ),
        (
            OnCallPageChannel::CustomChannel,
            "custom_channel",
            "customNotificationChannelId",
            "custom channel",
            "Custom channel",
            false,
        ),
    ];

    for (ch, word, col, eng, card, is_default) in all_channels {
        assert_eq!(ch.arg_word(), word);
        assert_eq!(ch.column(), col);
        assert_eq!(OnCallPageChannel::from_column(col), Some(ch));
        assert_eq!(ch.english_name(), eng);
        assert_eq!(ch.card_term(), card);
        assert_eq!(ch.is_default_channel(), is_default);
        if is_default {
            assert_eq!(OnCallPageChannel::from_arg_word(word), Some(ch));
        } else {
            assert_eq!(OnCallPageChannel::from_arg_word(word), None);
        }
        let _ = ch.gentleness_rank();
    }
    assert_eq!(OnCallPageChannel::from_column("unknownCol"), None);

    // read_ladder_steps handles string numbers, null, invalid types, NaN, out-of-range clamping.
    let parsed = read_ladder_steps(&obj(json!({
        "steps": [
            "not-an-object",
            {"by": "unknown"},
            {"by": "sms", "afterMinutes": null},
            {"by": "call", "afterMinutes": "5"},
            {"by": "email", "afterMinutes": true},
            {"by": "push", "afterMinutes": 99999}
        ]
    })));
    assert_eq!(parsed.len(), 4);
    assert_eq!(describe_unverified_ways_for_model(&[]), "");
    assert!(describe_unverified_ways_for_model(&[OnCallPageChannel::Sms]).contains("Its SMS goes"));
    assert!(
        describe_unverified_ways_for_model(&[OnCallPageChannel::Sms, OnCallPageChannel::Call])
            .contains("Its SMS and phone call go")
    );
    assert!(nothing_verified(&[OnCallPageChannel::Sms]).contains("SMS"));

    // Metadata on SetHowToReachMe.
    assert_eq!(SetHowToReachMe.name(), SET_HOW_TO_REACH_ME);
    assert!(!SetHowToReachMe.description().is_empty());
    assert!(SetHowToReachMe.input_schema().get("properties").is_some());
    assert_eq!(
        SetHowToReachMe.required_permission_groups(&Map::new()),
        vec![vec!["CurrentUser"]]
    );
    assert!(SetHowToReachMe.products().is_empty());
    assert_eq!(SetHowToReachMe.plan_order(), PLAN_ORDER);
    let _ = SetHowToReachMe.title(&Map::new());
}

#[tokio::test]
async fn covers_live_postgres_usable_methods_unverified_admin_phone_and_save_lifecycle(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "ladder-test-secret".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    let email_id = Uuid::new_v4();
    let sms_admin_id = Uuid::new_v4();
    let push_id = Uuid::new_v4();
    let custom_ch_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Ada', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("ada-{user_id}@acme.com"))
    .bind(format!("ada-{user_id}"))
    .execute(&pool)
    .await?;
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'SRE', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("sre-{team_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev 1', $3, '#ff0000', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("isev-{inc_sev_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
    )
    .bind(alert_sev_id)
    .bind(project_id)
    .bind(format!("asev-{alert_sev_id}"))
    .execute(&pool)
    .await?;

    // Enable allowUnverifiedAdminPhoneNotifications in GlobalConfig!
    let gc_id: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "_id" FROM "GlobalConfig" WHERE "deletedAt" IS NULL LIMIT 1"#)
            .fetch_optional(&pool)
            .await?;
    if let Some(id) = gc_id {
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "allowUnverifiedAdminPhoneNotifications" = TRUE WHERE "_id" = $1"#,
        )
        .bind(id)
        .execute(&pool)
        .await?;
    } else {
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "allowUnverifiedAdminPhoneNotifications") VALUES ($1, 1, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await?;
    }

    // Verified email + admin-added unverified SMS + verified push + custom notification channel!
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "isVerified", "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
           VALUES ($1, 1, $2, $3, 'ada@acme.com', TRUE, FALSE, '123456', 0)"#,
    )
    .bind(email_id)
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserSMS" ("_id", "version", "projectId", "userId", "phone", "isVerified", "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
           VALUES ($1, 1, $2, $3, '+15551234567', FALSE, TRUE, '123456', 0)"#,
    )
    .bind(sms_admin_id)
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserPush" ("_id", "version", "projectId", "userId", "deviceToken", "deviceType", "isVerified", "criticalAlertSound", "criticalAlertVolume")
           VALUES ($1, 1, $2, $3, 'tok-1', 'Web', TRUE, 'default', 1.0)"#,
    )
    .bind(push_id)
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel" ("_id", "version", "name", "transport", "secret", "mqttRetain")
           VALUES ($1, 1, 'Pager', 'Webhook', 'sec', FALSE)"#,
    )
    .bind(custom_ch_id)
    .execute(&pool)
    .await?;

    let ctx = user_ctx(
        pool.clone(),
        Arc::clone(&service),
        project_id,
        Some(user_id),
    );
    let no_user_ctx = user_ctx(pool.clone(), Arc::clone(&service), project_id, None);

    // 1. read_usable_methods picks up verified email, admin-added unverified SMS, and verified push!
    let methods = read_usable_methods(&ctx, user_id).await?;
    assert_eq!(methods.len(), 3);
    assert!(methods
        .iter()
        .any(|m| m.channel == OnCallPageChannel::Sms && m.is_usable_unverified));

    // 2. prepare / check / execute validation refusals (empty steps, unsigned-in user, unverified-only channel).
    let empty_prep = SetHowToReachMe.prepare(Map::new(), &no_user_ctx).await;
    assert!(empty_prep.words.description.is_empty());
    assert!(SetHowToReachMe.check(&Map::new(), &ctx).await.is_some());
    assert!(SetHowToReachMe
        .check(
            &obj(json!({"steps": [{"by": "call", "afterMinutes": 0}]})),
            &ctx
        )
        .await
        .is_some());
    assert!(SetHowToReachMe.execute(&Map::new(), &ctx).await.is_err());
    assert!(SetHowToReachMe
        .execute(
            &obj(json!({"steps": [{"by": "email", "afterMinutes": 0}]})),
            &no_user_ctx
        )
        .await
        .is_err());
    assert!(SetHowToReachMe
        .execute(
            &obj(json!({"steps": [{"by": "call", "afterMinutes": 0}]})),
            &ctx
        )
        .await
        .is_err());

    // 3. apply_ladder rejects empty steps, unknown custom channel, invalid custom UUID, and unusable method!
    assert!(apply_ladder(&ctx, user_id, &[]).await.is_err());
    assert!(apply_ladder(
        &ctx,
        user_id,
        &[PagingLadderStep {
            method_column: "customNotificationChannelId",
            method_id: "not-a-uuid".to_string(),
            notify_after_minutes: 0,
            push_notification_level: None,
            repeat_every_minutes: None,
        }]
    )
    .await
    .is_err());
    assert!(apply_ladder(
        &ctx,
        user_id,
        &[PagingLadderStep {
            method_column: "customNotificationChannelId",
            method_id: Uuid::new_v4().to_string(),
            notify_after_minutes: 0,
            push_notification_level: None,
            repeat_every_minutes: None,
        }]
    )
    .await
    .is_err());
    assert!(apply_ladder(
        &ctx,
        user_id,
        &[PagingLadderStep {
            method_column: "userEmailId",
            method_id: Uuid::new_v4().to_string(),
            notify_after_minutes: 0,
            push_notification_level: None,
            repeat_every_minutes: None,
        }]
    )
    .await
    .is_err());

    // Seed an existing custom channel rule so SetHowToReachMe preserves it!
    for (rule_type, sev_col, sev_id) in [
        (
            "When incident on-call policy is executed",
            "incidentSeverityId",
            inc_sev_id,
        ),
        (
            "When incident episode on-call policy is executed",
            "incidentSeverityId",
            inc_sev_id,
        ),
        (
            "When alert on-call policy is executed",
            "alertSeverityId",
            alert_sev_id,
        ),
        (
            "When alert episode on-call policy is executed",
            "alertSeverityId",
            alert_sev_id,
        ),
    ] {
        let sql = format!(
            r#"INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId",
                   "ruleType", "{sev_col}", "customNotificationChannelId",
                   "notifyAfterMinutes", "pushNotificationLevel", "repeatEveryMinutes")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 0, 'Critical', 0)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(user_id)
            .bind(rule_type)
            .bind(sev_id)
            .bind(custom_ch_id)
            .execute(&pool)
            .await?;
    }

    // 4. Full prepare -> check -> execute with SMS (unverified admin) + push + email + left-out call!
    let ask_args = obj(json!({
        "steps": [
            {"by": "sms", "afterMinutes": 0},
            {"by": "push", "afterMinutes": 1},
            {"by": "call", "afterMinutes": 5}
        ]
    }));
    let prepared = SetHowToReachMe.prepare(ask_args.clone(), &ctx).await;
    assert!(!prepared.words.description.is_empty());
    assert!(SetHowToReachMe
        .check(&prepared.arguments, &ctx)
        .await
        .is_none());

    let res = SetHowToReachMe
        .execute(&prepared.arguments, &ctx)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(res.text_for_llm.contains("Left out"));
    assert!(res.text_for_llm.contains("not verified yet"));
    assert!(res
        .text_for_llm
        .contains("custom channels' steps were kept"));

    // 5. Calling check() again with the exact same ladder refuses with ALREADY_THE_LADDER!
    let same = SetHowToReachMe.check(&prepared.arguments, &ctx).await;
    assert_eq!(
        same.map(|r| r.told_model),
        Some(ALREADY_THE_LADDER.to_string())
    );

    // 6. Changing wait times exercises update + delete branches in apply_ladder!
    let updated_args = obj(json!({
        "steps": [
            {"by": "email", "afterMinutes": 0},
            {"by": "sms", "afterMinutes": 10}
        ]
    }));
    let res2 = SetHowToReachMe
        .execute(&updated_args, &ctx)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(res2.text_for_llm.contains("4 changed") || res2.text_for_llm.contains("4 removed"));

    Ok(())
}
