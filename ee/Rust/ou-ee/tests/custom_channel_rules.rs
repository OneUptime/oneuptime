//! `OnCallDutyPolicy:AddCustomChannelToEveryonesRules` (#14512): a custom channel that starts
//! paging everyone is added to the default on-call rules of everybody who is a member of a
//! project - the rules Node's `addDefaultNotificationRulesForVerifiedMethod` writes for a
//! verified method, for every severity, paging at once - and a channel done is never swept
//! again. Nothing is added while the license does not include custom channels.

use chrono::{Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_db_ch::client::{ClickHouseClient, ClickHouseConfig};
use ou_ee::custom_channel_rules::{
    add_custom_channels_to_everyones_rules_paged, ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB,
};
use ou_ee::license::TrustedLicenseKeyRing;
use ou_ee::license::{InMemoryLicenseInputsLoader, LicenseInputs, LicenseProvider};
use ou_ee::pg_governance::{PgAuditLogRecorder, PgGovernanceStore};
use ou_ee::session_length::{PgSessionLengthStore, SessionLengthProvider};
use ou_ee::workers::{enterprise_job_catalog, EnterpriseJobContext, EnterpriseJobExecutor};
use ou_workers::catalog::DomainJobExecutor;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const INCIDENT_EXECUTED: &str = "When incident on-call policy is executed";
const ALERT_EXECUTED: &str = "When alert on-call policy is executed";
const ALERT_EPISODE_EXECUTED: &str = "When alert episode on-call policy is executed";
const INCIDENT_EPISODE_EXECUTED: &str = "When incident episode on-call policy is executed";
const GOES_ON_CALL: &str = "When user goes on call";
const GOES_OFF_CALL: &str = "When user goes off call";

async fn insert_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'P', $2)"#)
        .bind(id)
        .bind(format!("p-{}", id.simple()))
        .execute(pool)
        .await?;
    Ok(id)
}

async fn insert_user(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, $2, $3)"#)
        .bind(id)
        .bind(format!("{}@rules.test", id.simple()))
        .bind(format!("u-{}", id.simple()))
        .execute(pool)
        .await?;
    Ok(id)
}

async fn insert_team(pool: &PgPool, project_id: Uuid) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'T', $3)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("t-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_member(
    pool: &PgPool,
    project_id: Uuid,
    team_id: Uuid,
    user_id: Uuid,
    accepted: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .bind(accepted)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_severity(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let sql = format!(
        r#"INSERT INTO "{table}" (_id, version, "projectId", name, slug, color, "order")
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

/// A channel as the API stores it.
async fn insert_channel(
    pool: &PgPool,
    is_enabled: bool,
    pages_everyone: bool,
    added_at: Option<chrono::DateTime<Utc>>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel"
           (_id, version, name, secret, "webhookUrl", "isEnabled", "pageEveryoneByDefault", "addedToEveryonesRulesAt")
           VALUES ($1, 1, $2, $3, 'https://pager.example.com/hook', $4, $5, $6)"#,
    )
    .bind(id)
    .bind(format!("Pager {}", id.simple()))
    .bind("a".repeat(64))
    .bind(is_enabled)
    .bind(pages_everyone)
    .bind(added_at)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The rules a person has for a channel: (rule type, incident severity, alert severity, wait).
async fn rules_of(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    channel_id: Uuid,
) -> Result<Vec<(String, Option<Uuid>, Option<Uuid>, i32)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "ruleType", "incidentSeverityId", "alertSeverityId", "notifyAfterMinutes"
           FROM "UserNotificationRule"
           WHERE "projectId" = $1 AND "userId" = $2 AND "customNotificationChannelId" = $3
             AND "deletedAt" IS NULL
           ORDER BY "ruleType", "incidentSeverityId", "alertSeverityId""#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(channel_id)
    .fetch_all(pool)
    .await
}

fn executor(
    pool: &PgPool,
    license_from: chrono::DateTime<Utc>,
) -> Result<EnterpriseJobExecutor, Box<dyn std::error::Error>> {
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let license = Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
            enterprise_edition_first_seen_at: Some(license_from),
            ..LicenseInputs::default()
        })),
        TrustedLicenseKeyRing::empty(),
    ));
    let ctx = EnterpriseJobContext::new(
        pool.clone(),
        None,
        EnvSource::new(),
        Arc::clone(&license),
        Arc::new(SessionLengthProvider::new(Arc::new(
            PgSessionLengthStore::new(pool.clone()),
        ))),
        Arc::new(PgAuditLogRecorder::new(
            pool.clone(),
            ch.clone(),
            license,
            false,
        )),
        Arc::new(PgGovernanceStore::new(pool.clone(), ch, None)),
        None,
    );
    Ok(EnterpriseJobExecutor::new(Arc::new(ctx)))
}

async fn run_job(
    executor: &EnterpriseJobExecutor,
) -> Result<ou_workers::catalog::JobExecutionResult, Box<dyn std::error::Error>> {
    let spec = enterprise_job_catalog()
        .iter()
        .find(|spec| spec.name == ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB)
        .ok_or("no job")?;
    // As CustomNotificationChannelService queues it the moment a channel starts paging
    // everyone; the scheduled run has no data, and does the same.
    let ctx = WorkerJobContext::new(
        spec.name,
        spec.queue,
        json!({ "jobName": spec.name, "data": { "customNotificationChannelId": Uuid::new_v4().to_string() } }),
        JobDeadline::none(),
    );
    Ok(executor.execute(spec, &ctx).await?)
}

#[tokio::test]
async fn a_channel_that_pages_everyone_is_added_to_every_members_default_rules() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // Two projects: two incident severities and an alert one in the first, the other way
    // round in the second.
    let first = insert_project(&pool).await?;
    let second = insert_project(&pool).await?;
    let first_incident = [
        insert_severity(&pool, "IncidentSeverity", first).await?,
        insert_severity(&pool, "IncidentSeverity", first).await?,
    ];
    let first_alert = insert_severity(&pool, "AlertSeverity", first).await?;
    let second_incident = insert_severity(&pool, "IncidentSeverity", second).await?;
    let second_alert = [
        insert_severity(&pool, "AlertSeverity", second).await?,
        insert_severity(&pool, "AlertSeverity", second).await?,
    ];
    // Someone on two teams of the first project and in the second; someone invited who has
    // not accepted; a member who already has the channel's on-call rule and one of its
    // incident rules.
    let both = insert_user(&pool).await?;
    let invited = insert_user(&pool).await?;
    let kept = insert_user(&pool).await?;
    let first_team = insert_team(&pool, first).await?;
    let other_team = insert_team(&pool, first).await?;
    let second_team = insert_team(&pool, second).await?;
    insert_member(&pool, first, first_team, both, true).await?;
    insert_member(&pool, first, other_team, both, true).await?;
    insert_member(&pool, second, second_team, both, true).await?;
    insert_member(&pool, first, first_team, invited, false).await?;
    insert_member(&pool, first, first_team, kept, true).await?;

    let channel = insert_channel(&pool, true, true, None).await?;
    let off = insert_channel(&pool, false, true, None).await?;
    let not_everyone = insert_channel(&pool, true, false, None).await?;
    let done = insert_channel(
        &pool,
        true,
        true,
        Some(Utc::now() - ChronoDuration::days(1)),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule"
           (_id, version, "projectId", "userId", "ruleType", "incidentSeverityId", "customNotificationChannelId", "notifyAfterMinutes")
           VALUES ($1, 1, $3, $4, $5, NULL, $8, 15),
                  ($2, 1, $3, $4, $6, $7, $8, 30)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(first)
    .bind(kept)
    .bind(GOES_ON_CALL)
    .bind(INCIDENT_EXECUTED)
    .bind(first_incident[0])
    .bind(channel)
    .execute(&pool)
    .await?;

    let exec = executor(&pool, Utc::now() - ChronoDuration::days(1))?;
    let ran = run_job(&exec).await?;
    assert_eq!(ran.records_processed, 1, "{}", ran.summary);

    // Each card of each project pages at once, once per severity; the shift rules once each.
    let mut expected_first: Vec<(String, Option<Uuid>, Option<Uuid>, i32)> = Vec::new();
    for severity in first_incident {
        expected_first.push((INCIDENT_EXECUTED.to_string(), Some(severity), None, 0));
        expected_first.push((
            INCIDENT_EPISODE_EXECUTED.to_string(),
            Some(severity),
            None,
            0,
        ));
    }
    expected_first.push((ALERT_EXECUTED.to_string(), None, Some(first_alert), 0));
    expected_first.push((
        ALERT_EPISODE_EXECUTED.to_string(),
        None,
        Some(first_alert),
        0,
    ));
    expected_first.push((GOES_OFF_CALL.to_string(), None, None, 0));
    expected_first.push((GOES_ON_CALL.to_string(), None, None, 0));
    expected_first.sort();
    let mut have = rules_of(&pool, first, both, channel).await?;
    have.sort();
    assert_eq!(have, expected_first);

    let mut expected_second: Vec<(String, Option<Uuid>, Option<Uuid>, i32)> = vec![
        (
            INCIDENT_EXECUTED.to_string(),
            Some(second_incident),
            None,
            0,
        ),
        (
            INCIDENT_EPISODE_EXECUTED.to_string(),
            Some(second_incident),
            None,
            0,
        ),
        (GOES_OFF_CALL.to_string(), None, None, 0),
        (GOES_ON_CALL.to_string(), None, None, 0),
    ];
    for severity in second_alert {
        expected_second.push((ALERT_EXECUTED.to_string(), None, Some(severity), 0));
        expected_second.push((ALERT_EPISODE_EXECUTED.to_string(), None, Some(severity), 0));
    }
    expected_second.sort();
    let mut have = rules_of(&pool, second, both, channel).await?;
    have.sort();
    assert_eq!(have, expected_second);

    // An invitation not accepted gets nothing; a rule a person had is kept as it was.
    assert!(rules_of(&pool, first, invited, channel).await?.is_empty());
    let kept_rules = rules_of(&pool, first, kept, channel).await?;
    assert_eq!(kept_rules.len(), expected_first.len());
    assert!(kept_rules.contains(&(GOES_ON_CALL.to_string(), None, None, 15)));
    assert!(!kept_rules.contains(&(GOES_ON_CALL.to_string(), None, None, 0)));
    let incident_rule = |minutes: i32| {
        (
            INCIDENT_EXECUTED.to_string(),
            Some(first_incident[0]),
            None,
            minutes,
        )
    };
    assert!(kept_rules.contains(&incident_rule(30)));
    assert!(!kept_rules.contains(&incident_rule(0)));

    // The other channels are left alone: off, not paging everyone, or done already.
    for other in [off, not_everyone, done] {
        assert!(rules_of(&pool, first, both, other).await?.is_empty());
    }
    let added_at: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "addedToEveryonesRulesAt" FROM "CustomNotificationChannel" WHERE _id = $1"#,
    )
    .bind(channel)
    .fetch_one(&pool)
    .await?;
    assert!(added_at.is_some(), "the channel is marked done");

    // A rule removed afterwards stays removed: the channel is never swept again.
    sqlx::query(
        r#"UPDATE "UserNotificationRule" SET "deletedAt" = now()
           WHERE "userId" = $1 AND "customNotificationChannelId" = $2 AND "ruleType" = $3"#,
    )
    .bind(both)
    .bind(channel)
    .bind(GOES_OFF_CALL)
    .execute(&pool)
    .await?;
    let again = run_job(&exec).await?;
    assert_eq!(again.records_processed, 0);
    assert!(!rules_of(&pool, first, both, channel)
        .await?
        .iter()
        .any(|rule| rule.0 == GOES_OFF_CALL));
    Ok(())
}

#[tokio::test]
async fn members_are_read_a_page_at_a_time_and_each_is_done_once() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = insert_project(&pool).await?;
    let team = insert_team(&pool, project).await?;
    let mut people = Vec::new();
    for _ in 0..5 {
        let user = insert_user(&pool).await?;
        insert_member(&pool, project, team, user, true).await?;
        people.push(user);
    }
    let channel = insert_channel(&pool, true, true, None).await?;
    let run = add_custom_channels_to_everyones_rules_paged(&pool, Utc::now(), 2).await?;
    assert_eq!((run.finished, run.failed), (1, 0));
    for user in people {
        // No severities: the two shift rules.
        assert_eq!(rules_of(&pool, project, user, channel).await?.len(), 2);
    }
    Ok(())
}

#[tokio::test]
async fn a_channel_that_cannot_be_added_is_left_to_the_next_run() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = insert_project(&pool).await?;
    let team = insert_team(&pool, project).await?;
    let user = insert_user(&pool).await?;
    insert_member(&pool, project, team, user, true).await?;
    let channel = insert_channel(&pool, true, true, None).await?;
    // The rules cannot be written: the run says so and leaves the channel to do.
    sqlx::query(r#"ALTER TABLE "UserNotificationRule" RENAME TO "UserNotificationRuleAway""#)
        .execute(&pool)
        .await?;
    let run = add_custom_channels_to_everyones_rules_paged(&pool, Utc::now(), 10).await?;
    assert_eq!((run.finished, run.failed), (0, 1));
    assert!(run.first_error.is_some());
    let exec = executor(&pool, Utc::now() - ChronoDuration::days(1))?;
    let ran = run_job(&exec).await?;
    assert_eq!(ran.records_processed, 0);
    assert!(
        ran.summary.contains("tried again by the next run"),
        "{}",
        ran.summary
    );
    sqlx::query(r#"ALTER TABLE "UserNotificationRuleAway" RENAME TO "UserNotificationRule""#)
        .execute(&pool)
        .await?;
    let added_at: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "addedToEveryonesRulesAt" FROM "CustomNotificationChannel" WHERE _id = $1"#,
    )
    .bind(channel)
    .fetch_one(&pool)
    .await?;
    assert!(added_at.is_none());

    // The next run adds it.
    let next = run_job(&exec).await?;
    assert_eq!(next.records_processed, 1);
    assert_eq!(rules_of(&pool, project, user, channel).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn nothing_is_added_while_the_license_does_not_include_custom_channels() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = insert_project(&pool).await?;
    let team = insert_team(&pool, project).await?;
    let user = insert_user(&pool).await?;
    insert_member(&pool, project, team, user, true).await?;
    let channel = insert_channel(&pool, true, true, None).await?;
    // The trial ended long ago, and no license was installed.
    let lapsed = executor(&pool, Utc::now() - ChronoDuration::days(60))?;
    let ran = run_job(&lapsed).await?;
    assert_eq!(ran.records_processed, 0);
    assert!(ran.summary.contains("not active"), "{}", ran.summary);
    assert!(rules_of(&pool, project, user, channel).await?.is_empty());
    let added_at: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "addedToEveryonesRulesAt" FROM "CustomNotificationChannel" WHERE _id = $1"#,
    )
    .bind(channel)
    .fetch_one(&pool)
    .await?;
    assert!(
        added_at.is_none(),
        "the first run once it is active catches up"
    );

    // On OneUptime Cloud the feature is always on.
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let license = Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
            enterprise_edition_first_seen_at: Some(Utc::now() - ChronoDuration::days(60)),
            ..LicenseInputs::default()
        })),
        TrustedLicenseKeyRing::empty(),
    ));
    let cloud = EnterpriseJobExecutor::new(Arc::new(EnterpriseJobContext::new(
        pool.clone(),
        None,
        EnvSource::from_pairs([("BILLING_ENABLED", "true")]),
        Arc::clone(&license),
        Arc::new(SessionLengthProvider::new(Arc::new(
            PgSessionLengthStore::new(pool.clone()),
        ))),
        Arc::new(PgAuditLogRecorder::new(
            pool.clone(),
            ch.clone(),
            license,
            false,
        )),
        Arc::new(PgGovernanceStore::new(pool.clone(), ch, None)),
        None,
    )));
    assert_eq!(run_job(&cloud).await?.records_processed, 1);
    assert_eq!(rules_of(&pool, project, user, channel).await?.len(), 2);
    Ok(())
}
