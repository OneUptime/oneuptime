//! What a project's AI used today, against its daily limits and its lanes' autonomous budgets
//! (`AIService`), over the stores in memory and on PostgreSQL, with and without Valkey.

use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_ai::daily_limits::{ProjectAiDailyLimit, ProjectAiDailyLimitValues, ProjectAiDailyUsage};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::governance::{AI_ALERT_INVESTIGATION_FEATURE, AI_INCIDENT_INVESTIGATION_FEATURE};
use ou_ai::store::memory::InMemoryProject;
use ou_ai::store::{LlmLogRecord, LlmLogStatus, ProjectAiRow};
use ou_ai::usage::{
    is_billed_on, AiUsage, AlreadyRead, AutonomousBudgetStatus, BOTH_SUBJECTS_MESSAGE,
};
use ou_db_pg::DbError;
use uuid::Uuid;

use crate::common::{provider, Stores, TestResult, OTHER_PROJECT, PROJECT};
use crate::daily_usage::valkey;

fn usage_of(stores: &Stores, counter: AiDailyUsageCounter, billing: bool) -> AiUsage {
    AiUsage::new(
        Arc::clone(&stores.projects),
        Arc::clone(&stores.providers),
        Arc::clone(&stores.logs),
        counter,
        billing,
    )
}

fn call(feature: &str, tokens: i64, cents: i64) -> LlmLogRecord {
    let mut log = LlmLogRecord::new(PROJECT, LlmLogStatus::Success);
    log.feature = Some(feature.to_string());
    log.model_name = Some("acme-model".to_string());
    log.total_tokens = tokens;
    log.cost_in_usd_cents = cents;
    log.was_billed = cents > 0;
    log
}

fn limited(project: ProjectAiRow) -> InMemoryProject {
    InMemoryProject {
        ai: project,
        ..InMemoryProject::default()
    }
}

async fn daily_usage(stores: &Stores) -> TestResult {
    let now = Utc::now();
    let reached_at = now - Duration::hours(2);
    stores
        .add_project(
            PROJECT,
            &limited(ProjectAiRow {
                ai_daily_token_limit: Some(1000),
                ai_daily_spend_limit_in_usd: Some(1),
                ai_daily_spend_limit_reached_at: Some(reached_at),
                ai_daily_token_limit_reached_at: Some(reached_at - Duration::hours(1)),
                incident_ai_daily_autonomous_token_limit: Some(300),
                alert_ai_daily_autonomous_token_limit: Some(0),
                ..ProjectAiRow::default()
            }),
        )
        .await?;
    stores
        .add_project(OTHER_PROJECT, &InMemoryProject::default())
        .await?;
    stores.add_log_at(&call("Ask AI", 400, 60), now).await?;
    stores
        .add_log_at(&call("Ask AI", 400, 50), now - Duration::days(1))
        .await?;
    let mut incident_call = call(AI_INCIDENT_INVESTIGATION_FEATURE, 200, 0);
    incident_call.incident_id = Some(Uuid::new_v4());
    stores.add_log_at(&incident_call, now).await?;

    // The page: every token counted, spend only where AI is billed.
    let billed = usage_of(stores, AiDailyUsageCounter::without_valkey(), true);
    let today = billed.project_daily_usage(PROJECT, now).await?;
    assert_eq!(
        today.usage,
        ProjectAiDailyUsage {
            used_tokens_today: 600,
            spent_today_in_usd_cents: 60
        }
    );
    assert_eq!(
        today.limits,
        ProjectAiDailyLimitValues {
            token_limit: Some(1000),
            spend_limit_in_usd: Some(1)
        }
    );
    assert_eq!(today.reached_limit, None);
    assert_eq!(today.day_started_at, ou_ai::daily_limits::day_start(now));
    assert_eq!(today.resets_at, ou_ai::daily_limits::next_reset(now));
    let free = usage_of(stores, AiDailyUsageCounter::without_valkey(), false);
    let today = free.project_daily_usage(PROJECT, now).await?;
    assert_eq!(today.usage.spent_today_in_usd_cents, 0);
    assert_eq!(today.limits.spend_limit_in_usd, None);
    assert!(!free.is_billing_enabled());
    let nothing = billed.project_daily_usage(OTHER_PROJECT, now).await?;
    assert_eq!(nothing.limits, ProjectAiDailyLimitValues::default());
    assert_eq!(nothing.usage, ProjectAiDailyUsage::default());

    // Is AI billed? Only where billing is on and the provider is a priced global one.
    assert!(!free.is_project_ai_billed(PROJECT, None).await?);
    assert!(!billed.is_project_ai_billed(PROJECT, None).await?);
    assert!(!billed.is_project_ai_billed(PROJECT, Some(None)).await?);
    let mut hosted = provider("Hosted", None);
    hosted.is_global_llm = true;
    hosted.cost_per_million_tokens_in_usd_cents = Some(100);
    assert!(
        billed
            .is_project_ai_billed(PROJECT, Some(Some(&hosted)))
            .await?
    );
    stores.add_provider(&hosted).await?;
    assert!(billed.is_project_ai_billed(PROJECT, None).await?);
    assert!(is_billed_on(Some(&hosted), true));
    assert!(!is_billed_on(Some(&hosted), false));
    assert!(!is_billed_on(None, true));

    // The limits for one piece of work: nothing read without a limit.
    let status = billed
        .project_daily_limit_status(OTHER_PROJECT, AlreadyRead::default(), now)
        .await?;
    assert_eq!(status.reached_limit, None);
    assert!(!status.is_spend_counted);
    assert_eq!(status.resets_at, ou_ai::daily_limits::next_reset(now));
    // A spend limit alone, on work that is not billed, reads nothing.
    let spend_only = ProjectAiRow {
        ai_daily_spend_limit_in_usd: Some(0),
        ..ProjectAiRow::default()
    };
    let status = billed
        .project_daily_limit_status(
            PROJECT,
            AlreadyRead {
                project: Some(Some(&spend_only)),
                is_billed: Some(false),
                llm_provider: None,
            },
            now,
        )
        .await?;
    assert_eq!(status.usage, ProjectAiDailyUsage::default());
    assert!(!status.is_spend_counted);
    // On billed work, the spend limit is counted: 60 cents reach a limit of 0 dollars.
    let status = billed
        .project_daily_limit_status(
            PROJECT,
            AlreadyRead {
                project: Some(Some(&spend_only)),
                ..AlreadyRead::default()
            },
            now,
        )
        .await?;
    assert!(status.is_spend_counted);
    assert_eq!(status.reached_limit, Some(ProjectAiDailyLimit::Spend));
    assert_eq!(status.last_reached_at, None);
    // The row's limits, read: the spend limit of 1 dollar is not reached, the tokens neither.
    let status = billed
        .project_daily_limit_status(PROJECT, AlreadyRead::default(), now)
        .await?;
    assert_eq!(status.usage.used_tokens_today, 600);
    assert_eq!(status.reached_limit, None);
    stores.add_log_at(&call("Ask AI", 500, 45), now).await?;
    let status = billed
        .project_daily_limit_status(PROJECT, AlreadyRead::default(), now)
        .await?;
    assert_eq!(status.reached_limit, Some(ProjectAiDailyLimit::Tokens));
    let row = stores
        .projects
        .project_ai_row(PROJECT)
        .await?
        .ok_or("no row")?;
    assert_eq!(status.last_reached_at, row.ai_daily_token_limit_reached_at);
    let tokens_only_free = billed
        .project_daily_limit_status(
            PROJECT,
            AlreadyRead {
                project: Some(Some(&ProjectAiRow {
                    ai_daily_token_limit: Some(10_000),
                    ai_daily_spend_limit_in_usd: Some(1),
                    ..row.clone()
                })),
                is_billed: Some(true),
                llm_provider: None,
            },
            now,
        )
        .await?;
    assert_eq!(
        tokens_only_free.reached_limit,
        Some(ProjectAiDailyLimit::Spend)
    );
    assert_eq!(
        tokens_only_free.last_reached_at,
        row.ai_daily_spend_limit_reached_at
    );
    let unknown = billed
        .project_daily_limit_status(
            PROJECT,
            AlreadyRead {
                project: Some(None),
                ..AlreadyRead::default()
            },
            now,
        )
        .await?;
    assert_eq!(unknown.limits, ProjectAiDailyLimitValues::default());

    // The lanes' autonomous budgets.
    let incident = Some(Uuid::new_v4());
    let alert = Some(Uuid::new_v4());
    assert_eq!(
        billed
            .autonomous_daily_budget_status(PROJECT, incident, alert, now)
            .await,
        Err(DbError::BadData(BOTH_SUBJECTS_MESSAGE.to_string()))
    );
    let none = AutonomousBudgetStatus {
        exhausted: false,
        limit_in_tokens: None,
        used_tokens_today: 0,
    };
    assert_eq!(
        billed
            .autonomous_daily_budget_status(PROJECT, None, None, now)
            .await?,
        none
    );
    assert_eq!(
        billed
            .autonomous_daily_budget_status(OTHER_PROJECT, incident, None, now)
            .await?,
        none
    );
    assert_eq!(
        billed
            .autonomous_daily_budget_status(PROJECT, None, alert, now)
            .await?,
        AutonomousBudgetStatus {
            exhausted: true,
            limit_in_tokens: Some(0),
            used_tokens_today: 0
        }
    );
    assert_eq!(
        billed
            .autonomous_daily_budget_status(PROJECT, incident, None, now)
            .await?,
        AutonomousBudgetStatus {
            exhausted: false,
            limit_in_tokens: Some(300),
            used_tokens_today: 200
        }
    );
    let mut more = call(AI_INCIDENT_INVESTIGATION_FEATURE, 100, 0);
    more.incident_id = incident;
    stores.add_log_at(&more, now).await?;
    let mut other_lane = call(AI_ALERT_INVESTIGATION_FEATURE, 1000, 0);
    other_lane.alert_id = alert;
    stores.add_log_at(&other_lane, now).await?;
    assert_eq!(
        billed
            .autonomous_daily_budget_status(PROJECT, incident, None, now)
            .await?,
        AutonomousBudgetStatus {
            exhausted: true,
            limit_in_tokens: Some(300),
            used_tokens_today: 300
        }
    );
    Ok(())
}

#[tokio::test]
async fn daily_usage_in_memory() -> TestResult {
    daily_usage(&Stores::memory()).await
}

#[tokio::test]
async fn daily_usage_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    daily_usage(&stores).await
}

#[tokio::test]
async fn limits_are_checked_against_the_count_in_valkey() -> TestResult {
    let client = ou_testkit::or_skip!(valkey().await?);
    let stores = Stores::memory();
    let project = Uuid::new_v4();
    stores
        .add_project(
            project,
            &limited(ProjectAiRow {
                ai_daily_token_limit: Some(1000),
                incident_ai_daily_autonomous_token_limit: Some(500),
                ..ProjectAiRow::default()
            }),
        )
        .await?;
    let now = Utc::now();
    let mut first = call(AI_INCIDENT_INVESTIGATION_FEATURE, 400, 0);
    first.project_id = project;
    let incident = Uuid::new_v4();
    first.incident_id = Some(incident);
    stores.add_log_at(&first, now).await?;
    let usage = usage_of(
        &stores,
        AiDailyUsageCounter::on_valkey(client.clone()),
        false,
    );
    assert!(format!("{usage:?}").contains("AiUsage"));
    let status = usage
        .project_daily_limit_status(project, AlreadyRead::default(), now)
        .await?;
    assert_eq!(status.usage.used_tokens_today, 400);
    let lane = usage
        .autonomous_daily_budget_status(project, Some(incident), None, now)
        .await?;
    assert_eq!(lane.used_tokens_today, 400);

    // Within the minute the count in Valkey answers: a call it was not told of is not seen.
    stores.add_log_at(&first, now).await?;
    let status = usage
        .project_daily_limit_status(project, AlreadyRead::default(), now)
        .await?;
    assert_eq!(status.usage.used_tokens_today, 400);
    // A call it is told of is.
    usage
        .counter()
        .record_call(&ou_ai::daily_usage::AiDailyUsageCall {
            project_id: project,
            now,
            model_name: Some("acme-model".to_string()),
            total_tokens: 700,
            cached_input_tokens: 0,
            cache_creation_tokens: 0,
            billed_cost_in_usd_cents: 0,
            lanes: vec![ou_ai::governance::AiDailyUsageLane::Incident],
        })
        .await;
    let status = usage
        .project_daily_limit_status(project, AlreadyRead::default(), now)
        .await?;
    assert_eq!(status.usage.used_tokens_today, 1100);
    assert_eq!(status.reached_limit, Some(ProjectAiDailyLimit::Tokens));
    let lane = usage
        .autonomous_daily_budget_status(project, Some(incident), None, now)
        .await?;
    assert!(lane.exhausted);
    let day = ou_ai::daily_usage::day_id(now);
    let project_key = ou_ai::daily_usage::project_key(project, &day);
    let lane_key =
        ou_ai::daily_usage::lane_key(project, ou_ai::governance::AiDailyUsageLane::Incident, &day)
            .ok_or("no lane key")?;
    for key in [
        ou_ai::daily_usage::marker_key(&project_key),
        ou_ai::daily_usage::marker_key(&lane_key),
        project_key,
        lane_key,
    ] {
        let _: i64 = fred::interfaces::KeysInterface::del(&client, key).await?;
    }
    Ok(())
}
