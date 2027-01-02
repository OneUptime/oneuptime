//! The AI stores, in memory and on PostgreSQL: the same reads and writes give the same
//! answers, over the rows Node's release writes.

use chrono::{Duration, Utc};
use ou_ai::store::memory::{InMemoryProject, InMemoryRun};
use ou_ai::store::{
    is_unowned_global_provider, parse_uuid, provider_for_chat, provider_for_project,
    selectable_providers, tokens_used_by_model_since, LlmLogRecord, LlmLogStatus, ProjectAiRow,
    ProjectBillingDetails, TokensUsedQuery, BOTH_LANES_MESSAGE,
};
use ou_ai::tokens::AiTokenUsageSum;
use ou_db_pg::DbError;
use serde_json::json;
use sqlx::Row;
use uuid::Uuid;

use crate::common::{provider, Stores, TestResult, OTHER_PROJECT, PROJECT, USER};

fn acme() -> InMemoryProject {
    InMemoryProject {
        ai: ProjectAiRow {
            enable_ai: false,
            ai_current_balance_in_usd_cents: 500,
            enable_auto_recharge_ai_balance: true,
            auto_ai_recharge_by_balance_in_usd: 50,
            auto_recharge_ai_when_current_balance_falls_in_usd: 15,
            low_ai_balance_notification_sent_to_owners: true,
            ai_daily_token_limit: Some(1000),
            ai_daily_spend_limit_in_usd: Some(5),
            ai_daily_token_limit_reached_at: Some(Utc::now() - Duration::hours(1)),
            ai_daily_spend_limit_reached_at: None,
            incident_ai_daily_autonomous_token_limit: Some(300),
            alert_ai_daily_autonomous_token_limit: Some(0),
        },
        billing: ProjectBillingDetails {
            name: Some("Acme".to_string()),
            payment_provider_customer_id: Some("cus_acme".to_string()),
            billing_marketplace: None,
            ..ProjectBillingDetails::default()
        },
        failed_ai_balance_charge_notification_sent_to_owners: true,
        not_enabled_ai_notification_sent_to_owners: true,
        ..InMemoryProject::default()
    }
}

async fn project_rows(stores: &Stores) -> TestResult {
    assert_eq!(stores.projects.project_ai_row(PROJECT).await?, None);
    assert_eq!(
        stores.projects.project_billing_details(PROJECT).await?,
        None
    );
    let project = acme();
    stores.add_project(PROJECT, &project).await?;
    let read = stores
        .projects
        .project_ai_row(PROJECT)
        .await?
        .ok_or("no row")?;
    // Timestamps come back as PostgreSQL keeps them: to the microsecond.
    assert_eq!(
        read.ai_daily_token_limit_reached_at
            .map(|at| at.timestamp_micros()),
        project
            .ai
            .ai_daily_token_limit_reached_at
            .map(|at| at.timestamp_micros())
    );
    assert_eq!(
        ProjectAiRow {
            ai_daily_token_limit_reached_at: None,
            ..read
        },
        ProjectAiRow {
            ai_daily_token_limit_reached_at: None,
            ..project.ai.clone()
        }
    );
    assert_eq!(
        stores.projects.project_billing_details(PROJECT).await?,
        Some(project.billing.clone())
    );

    // Calls billed at once each take theirs; the balance may go below 0.
    let (first, second) = tokio::join!(
        stores.projects.deduct_ai_balance(PROJECT, 300),
        stores.projects.deduct_ai_balance(PROJECT, 300)
    );
    first?;
    second?;
    let balance = |row: Option<ProjectAiRow>| row.map(|row| row.ai_current_balance_in_usd_cents);
    assert_eq!(
        balance(stores.projects.project_ai_row(PROJECT).await?),
        Some(-100)
    );

    stores.projects.credit_ai_balance(PROJECT, 2500).await?;
    let read = stores
        .projects
        .project_ai_row(PROJECT)
        .await?
        .ok_or("no row")?;
    assert_eq!(read.ai_current_balance_in_usd_cents, 2400);
    assert!(!read.low_ai_balance_notification_sent_to_owners);

    // A project that is not there changes nothing.
    stores.projects.deduct_ai_balance(OTHER_PROJECT, 1).await?;
    stores.projects.credit_ai_balance(OTHER_PROJECT, 1).await?;
    assert_eq!(stores.projects.project_ai_row(OTHER_PROJECT).await?, None);
    Ok(())
}

#[tokio::test]
async fn project_rows_in_memory() -> TestResult {
    let stores = Stores::memory();
    project_rows(&stores).await?;
    if let crate::common::Backing::Memory(store) = &stores.backing {
        let project = store.project(PROJECT).ok_or("no project")?;
        assert!(!project.failed_ai_balance_charge_notification_sent_to_owners);
        assert!(!project.not_enabled_ai_notification_sent_to_owners);
    }
    Ok(())
}

#[tokio::test]
async fn project_rows_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    project_rows(&stores).await?;
    let pool = stores.pool().ok_or("no pool")?;
    // The two deductions moved the row's version on, as TypeORM's decrement does; the credit
    // did not, as Node's atomic add does not, and cleared the owners' notice flags.
    let row = sqlx::query(r#"SELECT "version", "failedAiBalanceChargeNotificationSentToOwners", "lowAiBalanceNotificationSentToOwners", "notEnabledAiNotificationSentToOwners" FROM "Project" WHERE "_id" = $1"#)
        .bind(PROJECT)
        .fetch_one(pool)
        .await?;
    assert_eq!(row.try_get::<i32, _>("version")?, 3);
    assert!(!row.try_get::<bool, _>("failedAiBalanceChargeNotificationSentToOwners")?);
    assert!(!row.try_get::<bool, _>("lowAiBalanceNotificationSentToOwners")?);
    assert!(!row.try_get::<bool, _>("notEnabledAiNotificationSentToOwners")?);

    // A deleted project is no project.
    sqlx::query(r#"UPDATE "Project" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(PROJECT)
        .execute(pool)
        .await?;
    assert_eq!(stores.projects.project_ai_row(PROJECT).await?, None);
    assert_eq!(
        stores.projects.project_billing_details(PROJECT).await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn project_reads_fail_as_the_database_does() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    let pool = stores.pool().ok_or("no pool")?;
    pool.close().await;
    for result in [
        stores.projects.project_ai_row(PROJECT).await.map(|_| ()),
        stores
            .projects
            .project_billing_details(PROJECT)
            .await
            .map(|_| ()),
        stores.projects.deduct_ai_balance(PROJECT, 1).await,
        stores.projects.credit_ai_balance(PROJECT, 1).await,
        stores
            .logs
            .project_usage_by_model_since(PROJECT, Utc::now())
            .await
            .map(|_| ()),
        stores
            .logs
            .lane_usage_by_model_since(&lane_query(Some(Uuid::new_v4()), None))
            .await
            .map(|_| ()),
    ] {
        assert!(
            matches!(
                result,
                Err(DbError::Database(_) | DbError::ServiceUnavailable(_))
            ),
            "{result:?}"
        );
    }
    Ok(())
}

async fn providers(stores: &Stores) -> TestResult {
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    stores
        .add_project(OTHER_PROJECT, &InMemoryProject::default())
        .await?;
    assert_eq!(
        provider_for_project(stores.providers.as_ref(), PROJECT).await?,
        None
    );

    let mut global_b = provider("Global B", None);
    global_b.is_global_llm = true;
    global_b.cost_per_million_tokens_in_usd_cents = Some(500);
    global_b.description = Some("Hosted".to_string());
    let mut global_a = provider("Global A", None);
    global_a.is_global_llm = true;
    global_a.cost_per_million_tokens_in_usd_cents = Some(0);
    // A provider that has a project is that project's own, whatever it is marked as.
    let mut other_marked = provider("Marked by other", Some(OTHER_PROJECT));
    other_marked.is_global_llm = true;
    let mut own_b = provider("Own B", Some(PROJECT));
    own_b.api_key = Some(["sk", "own", "b"].join("-"));
    own_b.base_url = Some("https://llm.acme.test/v1".to_string());
    own_b.fast_model_name = Some("gpt-test-mini".to_string());
    own_b.request_timeout_in_seconds = Some(90);
    own_b.additional_params = Some(json!({"temperature": 0.2}));
    own_b.fast_model_cost_per_million_tokens_in_usd_cents = Some(25);
    // The column's default, as PostgreSQL gives it back.
    own_b.cost_per_million_tokens_in_usd_cents = Some(0);
    let own_a = provider("Own A", Some(PROJECT));
    let mut own_default = provider("Own Z default", Some(PROJECT));
    own_default.is_default = true;
    let other = provider("Other's", Some(OTHER_PROJECT));
    let nobodys = provider("Nobody's", None);
    for each in [
        &global_b,
        &global_a,
        &other_marked,
        &own_b,
        &own_a,
        &other,
        &nobodys,
    ] {
        stores.add_provider(each).await?;
    }

    // Without a default of its own, a project uses the newest global provider no project owns.
    let used = provider_for_project(stores.providers.as_ref(), PROJECT).await?;
    assert_eq!(used.as_ref().map(|p| p.id), Some(global_a.id));
    assert!(used.as_ref().is_some_and(is_unowned_global_provider));
    assert!(!is_unowned_global_provider(&other_marked));

    stores.add_provider(&own_default).await?;
    let used = provider_for_project(stores.providers.as_ref(), PROJECT).await?;
    assert_eq!(used.map(|p| p.id), Some(own_default.id));

    // Every field a call needs comes back, the API key decrypted.
    let read = stores.providers.provider_by_id(own_b.id).await?;
    assert_eq!(read.as_ref(), Some(&own_b));
    assert_eq!(stores.providers.provider_by_id(Uuid::new_v4()).await?, None);

    // The chosen provider when the project may use it; else the project's own.
    let chat = |id: Option<String>| async move {
        provider_for_chat(stores.providers.as_ref(), PROJECT, id.as_deref())
            .await
            .map(|p| p.map(|p| p.id))
    };
    assert_eq!(chat(Some(own_b.id.to_string())).await?, Some(own_b.id));
    assert_eq!(
        chat(Some(global_b.id.to_string())).await?,
        Some(global_b.id)
    );
    for theirs in [&other, &other_marked] {
        let id = theirs.id.to_string();
        assert_eq!(chat(Some(id.clone())).await?, Some(own_default.id));
        let used = provider_for_chat(stores.providers.as_ref(), OTHER_PROJECT, Some(&id)).await?;
        assert_eq!(used.map(|p| p.id), Some(theirs.id));
    }
    // One that is no project's and not marked global is nobody's to use.
    assert_eq!(
        chat(Some(nobodys.id.to_string())).await?,
        Some(own_default.id)
    );
    assert_eq!(
        chat(Some(Uuid::new_v4().to_string())).await?,
        Some(own_default.id)
    );
    assert_eq!(
        chat(Some("not-a-uuid".to_string())).await?,
        Some(own_default.id)
    );
    assert_eq!(chat(None).await?, Some(own_default.id));

    // The project's own (its default first, then by name), then the unowned global ones.
    let names = |list: Vec<ou_ai::store::LlmProviderRecord>| {
        list.into_iter().filter_map(|p| p.name).collect::<Vec<_>>()
    };
    assert_eq!(
        names(selectable_providers(stores.providers.as_ref(), PROJECT).await?),
        vec!["Own Z default", "Own A", "Own B", "Global A", "Global B"]
    );
    // The global ones, newest first.
    assert_eq!(
        names(stores.providers.global_providers().await?),
        vec!["Global A", "Global B"]
    );
    Ok(())
}

#[tokio::test]
async fn providers_in_memory() -> TestResult {
    providers(&Stores::memory()).await
}

#[tokio::test]
async fn providers_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    providers(&stores).await?;
    // The key is kept encrypted, as Node keeps it.
    let pool = stores.pool().ok_or("no pool")?;
    let keys: Vec<Option<String>> =
        sqlx::query_scalar(r#"SELECT "apiKey" FROM "LlmProvider" WHERE "apiKey" IS NOT NULL"#)
            .fetch_all(pool)
            .await?;
    assert_eq!(keys.len(), 1);
    assert!(keys.iter().flatten().all(|key| !key.contains("sk-own-b")));
    Ok(())
}

#[tokio::test]
async fn names_sort_with_no_name_last_in_memory() -> TestResult {
    let stores = Stores::memory();
    let mut unnamed = provider("x", None);
    unnamed.name = None;
    unnamed.is_global_llm = true;
    let mut named = provider("A", None);
    named.is_global_llm = true;
    let mut also_unnamed = unnamed.clone();
    also_unnamed.id = Uuid::new_v4();
    for each in [&unnamed, &named, &also_unnamed] {
        stores.add_provider(each).await?;
    }
    let ids: Vec<Uuid> = stores
        .providers
        .unowned_global_providers()
        .await?
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(ids.first(), Some(&named.id));
    assert_eq!(ids.len(), 3);
    Ok(())
}

#[test]
fn uuids_are_read_as_node_reads_them() {
    let id = "3f2504e0-4f89-41d3-9a0c-0305e82c3301";
    assert_eq!(parse_uuid(id).map(|u| u.to_string()), Some(id.to_string()));
    assert_eq!(
        parse_uuid(&id.to_uppercase()).map(|u| u.to_string()),
        Some(id.to_string())
    );
    for not_one in [
        "3f2504e04f8941d39a0c0305e82c3301",
        "3f2504e0-4f89-41d3-9a0c-0305e82c330",
        "3f2504e0+4f89-41d3-9a0c-0305e82c3301",
        "3f2504e0-4f89-41d3-9a0c-0305e82c330g",
        "{3f2504e0-4f89-41d3-9a0c-0305e82c33}",
    ] {
        assert_eq!(parse_uuid(not_one), None, "{not_one}");
    }
}

fn log(model: Option<&str>, feature: Option<&str>, tokens: i64) -> LlmLogRecord {
    let mut log = LlmLogRecord::new(PROJECT, LlmLogStatus::Success);
    log.model_name = model.map(str::to_string);
    log.feature = feature.map(str::to_string);
    log.total_tokens = tokens;
    log
}

fn lane_query(incident_id: Option<Uuid>, alert_id: Option<Uuid>) -> TokensUsedQuery {
    let list = |names: &[&str]| names.iter().map(ToString::to_string).collect();
    TokensUsedQuery {
        project_id: PROJECT,
        since: Utc::now() - Duration::hours(1),
        features: list(&["auto", "legacy-incident", "legacy-alert"]),
        incident_id,
        alert_id,
        legacy_incident_features: list(&["legacy-incident"]),
        legacy_alert_features: list(&["legacy-alert"]),
    }
}

fn sorted(mut sums: Vec<AiTokenUsageSum>) -> Vec<AiTokenUsageSum> {
    sums.sort_by(|a, b| a.model_name.cmp(&b.model_name));
    sums
}

fn sum(model: Option<&str>, total: u64, read: u64, write: u64) -> AiTokenUsageSum {
    AiTokenUsageSum {
        total_tokens: total,
        cached_input_tokens: read,
        cache_creation_tokens: write,
        model_name: model.map(str::to_string),
    }
}

async fn logs(stores: &Stores) -> TestResult {
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    stores
        .add_project(OTHER_PROJECT, &InMemoryProject::default())
        .await?;
    let now = Utc::now();
    let (incident, alert) = (Uuid::new_v4(), Uuid::new_v4());
    let (incident_run, alert_run, both_run, missing_run) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let run = |incident: bool, alert: bool| InMemoryRun {
        triggered_by_incident: incident,
        triggered_by_alert: alert,
    };
    stores
        .add_run(incident_run, PROJECT, run(true, false))
        .await?;
    stores.add_run(alert_run, PROJECT, run(false, true)).await?;
    stores.add_run(both_run, PROJECT, run(true, true)).await?;

    let mut l1 = log(Some("m"), Some("auto"), 10);
    l1.incident_id = Some(incident);
    l1.cached_input_tokens = 3;
    l1.cache_creation_tokens = 2;
    l1.cost_in_usd_cents = 5;
    l1.was_billed = true;
    let mut l2 = log(Some("m"), Some("auto"), 20);
    l2.alert_id = Some(alert);
    l2.cost_in_usd_cents = 7;
    let mut l3 = log(Some("m"), Some("auto"), 40);
    l3.incident_id = Some(incident);
    l3.alert_id = Some(alert);
    let l4 = log(None, Some("legacy-incident"), 80);
    let l5 = log(Some("m"), Some("legacy-alert"), 160);
    let mut l6 = log(Some("m"), Some("auto"), 320);
    l6.ai_run_id = Some(incident_run);
    let mut l7 = log(Some("m"), Some("auto"), 640);
    l7.ai_run_id = Some(alert_run);
    let mut l8 = log(Some("m"), Some("auto"), 1280);
    l8.ai_run_id = Some(both_run);
    let mut l9 = log(Some("other"), Some("auto"), 2560);
    l9.cost_in_usd_cents = 11;
    l9.was_billed = true;
    let mut l10 = log(Some("m"), Some("chat"), 5120);
    l10.incident_id = Some(incident);
    let mut l11 = log(Some("m"), Some("auto"), 1);
    l11.project_id = OTHER_PROJECT;
    let mut l13 = log(Some("m"), None, 2);
    l13.cached_input_tokens = 1;
    let mut l14 = log(Some("m"), Some("auto"), 10240);
    l14.ai_run_id = Some(missing_run);
    for each in [
        &l1, &l2, &l3, &l4, &l5, &l6, &l7, &l8, &l9, &l10, &l11, &l13, &l14,
    ] {
        stores.add_log_at(each, now).await?;
    }
    // Yesterday's call counts in no day since an hour ago.
    let mut l12 = log(Some("m"), Some("auto"), 4);
    l12.incident_id = Some(incident);
    stores.add_log_at(&l12, now - Duration::days(1)).await?;

    let since = now - Duration::hours(1);
    let usage = stores
        .logs
        .project_usage_by_model_since(PROJECT, since)
        .await?;
    assert_eq!(usage.billed_cost_in_usd_cents, 16);
    assert_eq!(
        sorted(usage.by_model),
        vec![
            sum(None, 80, 0, 0),
            sum(
                Some("m"),
                10 + 20 + 40 + 160 + 320 + 640 + 1280 + 5120 + 2 + 10240,
                4,
                2
            ),
            sum(Some("other"), 2560, 0, 0),
        ]
    );

    let lane = |incident_id, alert_id| {
        let query = lane_query(incident_id, alert_id);
        async move {
            tokens_used_by_model_since(stores.logs.as_ref(), &query)
                .await
                .map(sorted)
        }
    };
    assert_eq!(
        lane(Some(incident), None).await?,
        vec![sum(None, 80, 0, 0), sum(Some("m"), 330, 3, 2)]
    );
    assert_eq!(
        lane(None, Some(alert)).await?,
        vec![sum(Some("m"), 820, 0, 0)]
    );
    assert_eq!(
        lane(None, None).await?,
        vec![
            sum(Some("m"), 1280 + 10240, 0, 0),
            sum(Some("other"), 2560, 0, 0)
        ]
    );
    assert_eq!(
        lane(Some(incident), Some(alert)).await,
        Err(DbError::BadData(BOTH_LANES_MESSAGE.to_string()))
    );
    let mut no_features = lane_query(Some(incident), None);
    no_features.features.clear();
    assert_eq!(
        tokens_used_by_model_since(stores.logs.as_ref(), &no_features).await?,
        vec![]
    );
    Ok(())
}

#[tokio::test]
async fn logs_in_memory() -> TestResult {
    logs(&Stores::memory()).await
}

#[tokio::test]
async fn logs_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    logs(&stores).await?;
    // A deleted AI Log counts no more.
    stores.delete_logs(PROJECT).await?;
    let usage = stores
        .logs
        .project_usage_by_model_since(PROJECT, Utc::now() - Duration::hours(1))
        .await?;
    assert_eq!(usage, ou_ai::store::AiDayUsage::default());
    Ok(())
}

fn full_log(incident: Uuid) -> LlmLogRecord {
    let started = Utc::now() - Duration::seconds(3);
    LlmLogRecord {
        llm_provider_name: Some("Hosted".to_string()),
        llm_type: Some("Anthropic".to_string()),
        model_name: Some("claude-test".to_string()),
        is_global_provider: true,
        cost_in_usd_cents: 12,
        cost_per_million_tokens_in_usd_cents: Some(300),
        was_billed: true,
        status_message: Some("Done".to_string()),
        feature: Some("Incident Investigation".to_string()),
        request_prompt: Some("Why is it down?".to_string()),
        response_preview: Some("Because".to_string()),
        incident_id: Some(incident),
        user_id: Some(USER),
        ai_run_id: Some(Uuid::new_v4()),
        request_started_at: Some(started),
        request_completed_at: Some(started + Duration::seconds(2)),
        duration_ms: Some(2000),
        total_tokens: 1500,
        completion_tokens: 300,
        cached_input_tokens: 400,
        cache_creation_tokens: 100,
        ..LlmLogRecord::new(PROJECT, LlmLogStatus::BudgetExceeded)
    }
}

#[tokio::test]
async fn a_log_is_written_in_memory() -> TestResult {
    let stores = Stores::memory();
    let log = full_log(Uuid::new_v4());
    stores.logs.create_log(log.clone()).await?;
    if let crate::common::Backing::Memory(store) = &stores.backing {
        assert_eq!(store.logs(), vec![log]);
    }
    Ok(())
}

#[tokio::test]
async fn a_log_is_written_as_node_writes_it() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    let incident = Uuid::new_v4();
    stores.add_incident(incident, PROJECT).await?;
    let log = full_log(incident);
    let id = stores.logs.create_log(log.clone()).await?;
    let pool = stores.pool().ok_or("no pool")?;
    let row = sqlx::query(r#"SELECT * FROM "LlmLog" WHERE "_id" = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await?;
    let text = |column: &str| row.try_get::<Option<String>, _>(column);
    let whole = |column: &str| row.try_get::<Option<i32>, _>(column);
    assert_eq!(row.try_get::<Uuid, _>("projectId")?, PROJECT);
    assert_eq!(text("llmProviderName")?.as_deref(), Some("Hosted"));
    assert_eq!(text("llmType")?.as_deref(), Some("Anthropic"));
    assert_eq!(text("modelName")?.as_deref(), Some("claude-test"));
    assert!(row.try_get::<bool, _>("isGlobalProvider")?);
    assert_eq!(whole("costInUSDCents")?, Some(12));
    assert_eq!(whole("costPerMillionTokensInUSDCents")?, Some(300));
    assert!(row.try_get::<bool, _>("wasBilled")?);
    assert_eq!(text("status")?.as_deref(), Some("Budget Exceeded"));
    assert_eq!(text("statusMessage")?.as_deref(), Some("Done"));
    assert_eq!(text("feature")?.as_deref(), Some("Incident Investigation"));
    assert_eq!(text("requestPrompt")?.as_deref(), Some("Why is it down?"));
    assert_eq!(text("responsePreview")?.as_deref(), Some("Because"));
    assert_eq!(
        row.try_get::<Option<Uuid>, _>("incidentId")?,
        Some(incident)
    );
    assert_eq!(row.try_get::<Option<Uuid>, _>("alertId")?, None);
    assert_eq!(row.try_get::<Option<Uuid>, _>("userId")?, Some(USER));
    assert_eq!(row.try_get::<Option<Uuid>, _>("aiRunId")?, log.ai_run_id);
    let at = |column: &str| {
        row.try_get::<Option<chrono::DateTime<Utc>>, _>(column)
            .map(|at| at.map(|at| at.timestamp_millis()))
    };
    assert_eq!(
        at("requestStartedAt")?,
        log.request_started_at.map(|at| at.timestamp_millis())
    );
    assert_eq!(
        at("requestCompletedAt")?,
        log.request_completed_at.map(|at| at.timestamp_millis())
    );
    assert_eq!(whole("durationMs")?, Some(2000));
    assert_eq!(whole("totalTokens")?, Some(1500));
    assert_eq!(whole("completionTokens")?, Some(300));
    assert_eq!(whole("cachedInputTokens")?, Some(400));
    assert_eq!(whole("cacheCreationTokens")?, Some(100));
    assert_eq!(row.try_get::<i32, _>("version")?, 1);

    // A row Node could not write is refused as the database refuses it.
    let mut orphan = LlmLogRecord::new(PROJECT, LlmLogStatus::Error);
    orphan.alert_id = Some(Uuid::new_v4());
    assert!(stores.logs.create_log(orphan).await.is_err());
    Ok(())
}

#[test]
fn an_ai_logs_status_is_nodes() {
    use ou_ai::store::LlmLogStatus;
    let node = include_str!("../../../../../packages/Common/Types/LlmLogStatus.ts");
    for (name, status) in [
        ("Success", LlmLogStatus::Success),
        ("Error", LlmLogStatus::Error),
        ("InsufficientBalance", LlmLogStatus::InsufficientBalance),
        ("BudgetExceeded", LlmLogStatus::BudgetExceeded),
    ] {
        let declared = format!("  {name} = \"{}\",", status.as_str());
        assert!(node.contains(&declared), "{declared}");
    }
}

#[test]
fn a_providers_key_is_never_printed() {
    let provider = ou_ai::store::LlmProviderRecord {
        id: Uuid::from_u128(7),
        name: Some("Hosted".to_string()),
        api_key: Some(["sk", "never", "printed"].join("-")),
        base_url: Some("https://llm.example.com/v1".to_string()),
        ..ou_ai::store::LlmProviderRecord::default()
    };
    let printed = format!("{provider:?}");
    assert!(printed.contains("Hosted"), "{printed}");
    assert!(!printed.contains("never"), "{printed}");
    assert!(!printed.contains("llm.example.com"), "{printed}");
}
