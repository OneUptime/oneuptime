//! On-call duty's hooks.

use crate::common::{member, row, service, service_with, TestResult, PROJECT, USER_A, USER_B};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{CreateBy, DbError, InteractionProps, PlanType, UpdateBy};
use ou_domain_incidents::hooks::{
    IncidentsHookDeps, ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE,
    ON_CALL_POLICY_REQUIRED_MESSAGE, ON_CALL_TEST_PAGE_STARTED_ELSEWHERE_MESSAGE,
};
use serde_json::json;
use std::sync::Arc;
use tokio::task::JoinSet;
use uuid::Uuid;

/// `UserOnCallShiftReminderService`: a reminder is the session user's unless the client names
/// its owner, in the request's project, with a lead time from 15 minutes to two weeks - read
/// from text as Node reads it - and one per lead time.
#[tokio::test]
async fn a_shift_reminder_has_an_owner_a_project_and_one_lead_time_in_bounds() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    let service = service(&pool)?;
    let reminders = find_table("UserOnCallShiftReminder").ok_or("no table")?;
    let refused = |message: &str| Err::<(), _>(DbError::BadData(message.to_string()));

    // The session user's reminder, its lead time sent as text, in the request's project.
    let created = service
        .create(
            reminders,
            row(json!({"minutesBeforeShift": " 0x3C "})),
            &member(USER_A),
            vec![],
        )
        .await?;
    let id = Uuid::parse_str(created.record["_id"].as_str().ok_or("no _id")?)?;
    let stored: (Uuid, Uuid, i32) = sqlx::query_as(
        r#"SELECT "userId", "projectId", "minutesBeforeShift" FROM "UserOnCallShiftReminder" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        stored,
        (Uuid::parse_str(USER_A)?, Uuid::parse_str(PROJECT)?, 60)
    );

    // One reminder per lead time, however it is written.
    for data in [
        json!({"minutesBeforeShift": 60}),
        json!({"minutesBeforeShift": "60", "user": {"_id": USER_A}}),
    ] {
        assert_eq!(
            service
                .create(reminders, row(data), &member(USER_A), vec![])
                .await
                .map(drop),
            refused("You already have a reminder 60 minutes before your shifts.")
        );
    }

    // Its owner's two names must agree: one may not name nobody, nor another person - whom
    // only OneUptime may name, as the caller may create only their own reminders.
    let conflict = "Conflicting User references were provided. userId and user are names for the same field and must hold the same value: send only one of them, or the same id in each.";
    let mut root_in_project = InteractionProps::root();
    root_in_project.tenant_id = Some(PROJECT.to_string());
    for (data, props) in [
        (
            json!({"minutesBeforeShift": 90, "userId": USER_A, "user": null}),
            member(USER_A),
        ),
        (
            json!({"minutesBeforeShift": 90, "userId": USER_A, "user": {"_id": USER_B}}),
            root_in_project,
        ),
    ] {
        assert_eq!(
            service
                .create(reminders, row(data), &props, vec![])
                .await
                .map(drop),
            refused(conflict)
        );
    }

    // A lead time that is not a whole number of minutes in bounds.
    let bounds =
        "Reminder lead time must be a whole number of minutes between 15 and 20160 (two weeks).";
    for minutes in [
        json!(14),
        json!(20161),
        json!(60.5),
        json!("sixty"),
        json!(" "),
        json!(null),
    ] {
        assert_eq!(
            service
                .create(
                    reminders,
                    row(json!({"minutesBeforeShift": minutes})),
                    &member(USER_A),
                    vec![]
                )
                .await
                .map(drop),
            refused(bounds),
            "{minutes}"
        );
    }
    assert_eq!(
        service
            .create(reminders, row(json!({})), &member(USER_A), vec![])
            .await
            .map(drop),
        refused(bounds)
    );

    // OneUptime's own writes name the project and the owner, or are refused.
    assert_eq!(
        service
            .create(
                reminders,
                row(json!({"minutesBeforeShift": 60})),
                &InteractionProps::root(),
                vec![]
            )
            .await
            .map(drop),
        refused("projectId is required")
    );
    assert_eq!(
        service
            .create(
                reminders,
                row(json!({"minutesBeforeShift": 60, "projectId": PROJECT})),
                &InteractionProps::root(),
                vec![],
            )
            .await
            .map(drop),
        refused("userId is required")
    );
    service
        .create(
            reminders,
            row(json!({"minutesBeforeShift": 60, "projectId": PROJECT, "user": {"_id": USER_B}})),
            &InteractionProps::root(),
            vec![],
        )
        .await?;

    // A new lead time is held to the same bounds, and read from text the same way.
    let update = |minutes: serde_json::Value| {
        UpdateBy::by_id(
            id,
            row(json!({"minutesBeforeShift": minutes})),
            member(USER_A),
        )
    };
    service.update_by(reminders, update(json!("1440"))).await?;
    let (minutes,): (i32,) = sqlx::query_as(
        r#"SELECT "minutesBeforeShift" FROM "UserOnCallShiftReminder" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(minutes, 1440);
    assert_eq!(
        service
            .update_by(reminders, update(json!(5)))
            .await
            .map(drop),
        refused(bounds)
    );
    Ok(())
}

const POLICY: &str = "b1b1b1b1-1111-4111-8111-111111111111";

async fn add_policy(pool: &sqlx::PgPool) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version") VALUES ('{POLICY}', '{PROJECT}', 'Primary', 'primary', 1)"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

/// The rules of the policy, in order: their names and places.
async fn rules_of(pool: &sqlx::PgPool) -> Result<Vec<(String, i32)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "name", "order" FROM "OnCallDutyPolicyEscalationRule" WHERE "onCallDutyPolicyId" = $1 AND "deletedAt" IS NULL ORDER BY "order", "createdAt""#,
    )
    .bind(Uuid::parse_str(POLICY).unwrap_or_default())
    .fetch_all(pool)
    .await
}

/// `OnCallDutyPolicyEscalationRuleService.onBeforeCreate`: a rule belongs to a policy, named
/// either way; it is the policy's last level unless the create places it, and named for its
/// level unless the create names it; the schedules a create hands over must be ids; and on
/// the Free plan of a server that bills, a policy has one rule.
#[tokio::test]
async fn an_escalation_rule_is_the_policy_s_next_level_unless_placed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    add_policy(&pool).await?;
    let service = service(&pool)?;
    let rules = find_table("OnCallDutyPolicyEscalationRule").ok_or("no table")?;
    let refused = |message: &str| Err::<(), _>(DbError::BadData(message.to_string()));

    service
        .create(
            rules,
            row(json!({"onCallDutyPolicyId": POLICY})),
            &member(USER_A),
            vec![],
        )
        .await?;
    service
        .create(
            rules,
            row(json!({"onCallDutyPolicy": {"_id": POLICY}, "name": "  "})),
            &member(USER_A),
            vec![],
        )
        .await?;
    service
        .create(
            rules,
            row(json!({"onCallDutyPolicyId": POLICY, "name": "Managers", "order": 3})),
            &member(USER_A),
            vec![],
        )
        .await?;
    assert_eq!(
        rules_of(&pool).await?,
        vec![
            ("Level 1".to_string(), 1),
            ("Level 2".to_string(), 2),
            ("Managers".to_string(), 3)
        ]
    );

    assert_eq!(
        service
            .create(
                rules,
                row(json!({"name": "Nowhere"})),
                &member(USER_A),
                vec![]
            )
            .await
            .map(drop),
        refused("Pick the on-call policy this escalation rule belongs to.")
    );
    let mut handed_over = CreateBy::new(row(json!({"onCallDutyPolicyId": POLICY})), member(USER_A));
    handed_over.misc_data_props = row(json!({"nextInRotationSchedules": ["primary"]}));
    assert_eq!(
        service.create_with(rules, handed_over).await.map(drop),
        refused("nextInRotationSchedules must be a list of on-call schedule ids. \"primary\" is not one.")
    );

    // The Free plan holds a policy to one rule where the server bills; this one has three.
    let mut free = member(USER_A);
    free.current_plan = Some(PlanType::Free);
    let billing = service_with(&pool, &IncidentsHookDeps::new(true))?;
    assert_eq!(
        billing
            .create(
                rules,
                row(json!({"onCallDutyPolicyId": POLICY, "projectId": PROJECT})),
                &free,
                vec![]
            )
            .await
            .map(drop),
        refused("You can only create one escalation rule in free plan.")
    );
    Ok(())
}

/// Rules sent to a policy at the same moment do not pass the Free plan's one.
#[tokio::test]
async fn rules_sent_together_leave_a_free_plans_policy_with_one() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    add_policy(&pool).await?;
    let service = Arc::new(service_with(&pool, &IncidentsHookDeps::new(true))?);
    let rules = find_table("OnCallDutyPolicyEscalationRule").ok_or("no table")?;
    let mut free = member(USER_A);
    free.current_plan = Some(PlanType::Free);
    let mut sent = JoinSet::new();
    for _ in 0..20 {
        let (service, free) = (Arc::clone(&service), free.clone());
        let rule = row(json!({"onCallDutyPolicyId": POLICY}));
        sent.spawn(async move { service.create(rules, rule, &free, vec![]).await.map(drop) });
    }
    let only_one = "You can only create one escalation rule in free plan.";
    let mut taken = 0;
    while let Some(answer) = sent.join_next().await {
        match answer? {
            Ok(()) => taken += 1,
            Err(refusal) => assert_eq!(refusal, DbError::BadData(only_one.to_string())),
        }
    }
    assert_eq!(taken, 1);
    assert_eq!(rules_of(&pool).await?, [("Level 1".to_string(), 1)]);
    Ok(())
}

const RUN: &str = "b2b2b2b2-2222-4222-8222-222222222222";
const STEP: &str = "b3b3b3b3-3333-4333-8333-333333333333";

/// `UserOnCallLogService.onBeforeCreate`: every page starts Scheduled, whatever the create
/// says, but for a page merged into the person's open page, which starts Already Paged.
#[tokio::test]
async fn a_page_starts_scheduled_unless_merged_into_an_open_one() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    for statement in [
        format!(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "status", "statusMessage", "userNotificationEventType", "version") VALUES ('{RUN}', '{PROJECT}', 'Executing', 'Running', 'Incident Created', 1)"#
        ),
        format!(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "projectId", "onCallDutyPolicyExecutionLogId", "userNotificationEventType", "statusMessage", "status", "version") VALUES ('{STEP}', '{PROJECT}', '{RUN}', 'Incident Created', 'Paging', 'Executing', 1)"#
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(&pool)
            .await?;
    }
    let service = service(&pool)?;
    let pages = find_table("UserOnCallLog").ok_or("no table")?;
    let page = |status: &str, merged_into: Option<&str>| {
        let mut page = row(json!({
            "projectId": PROJECT,
            "userId": USER_A,
            "onCallDutyPolicyExecutionLogId": RUN,
            "onCallDutyPolicyExecutionLogTimelineId": STEP,
            "userNotificationEventType": "Incident Created",
            "statusMessage": "Paging",
            "status": status,
        }));
        if let Some(open) = merged_into {
            page.insert("mergedIntoUserOnCallLogId".to_string(), json!(open));
        }
        page
    };
    let status_of = |record: serde_json::Map<String, serde_json::Value>| {
        let pool = pool.clone();
        async move {
            let id =
                Uuid::parse_str(record["_id"].as_str().unwrap_or_default()).unwrap_or_default();
            sqlx::query_scalar::<_, String>(
                r#"SELECT "status" FROM "UserOnCallLog" WHERE "_id" = $1"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await
        }
    };
    let root = InteractionProps::root();
    let open = service
        .create(pages, page("Executing", None), &root, vec![])
        .await?;
    let open_id = open.record["_id"].as_str().unwrap_or_default().to_string();
    assert_eq!(status_of(open.record).await?, "Scheduled");
    let unmerged = service
        .create(pages, page("Already Paged", None), &root, vec![])
        .await?;
    assert_eq!(status_of(unmerged.record).await?, "Scheduled");
    let merged = service
        .create(pages, page("Already Paged", Some(&open_id)), &root, vec![])
        .await?;
    assert_eq!(status_of(merged.record).await?, "Already Paged");
    Ok(())
}

const ARCHIVED_POLICY: &str = "b4b4b4b4-4444-4444-8444-444444444444";

/// `OnCallDutyPolicyExecutionLogService.onBeforeCreate`: a run names its policy unless it is
/// OneUptime's own direct page, and is no test page; it is written waiting when it pages
/// later, scheduled otherwise, with the person who started it by hand and a first repeat; a
/// run of an archived policy is written as the error it is.
#[tokio::test]
async fn a_run_waits_or_is_scheduled_and_an_archived_policy_s_pages_no_one() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    for statement in [
        format!(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version") VALUES ('{POLICY}', '{PROJECT}', 'Primary', 'primary', 1)"#
        ),
        format!(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "isArchived", "version") VALUES ('{ARCHIVED_POLICY}', '{PROJECT}', 'Retired', 'retired', true, 1)"#
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(&pool)
            .await?;
    }
    let service = service(&pool)?;
    let runs = find_table("OnCallDutyPolicyExecutionLog").ok_or("no table")?;
    let refused = |message: &str| Err::<(), _>(DbError::BadData(message.to_string()));
    type Run = (
        String,
        String,
        Option<Uuid>,
        i32,
        Option<chrono::DateTime<chrono::Utc>>,
    );
    let stored = |record: serde_json::Map<String, serde_json::Value>| {
        let pool = pool.clone();
        async move {
            let id =
                Uuid::parse_str(record["_id"].as_str().unwrap_or_default()).unwrap_or_default();
            sqlx::query_as::<_, Run>(
                r#"SELECT "status", "statusMessage", "triggeredByUserId", "onCallPolicyExecutionRepeatCount", "pagingStartsAt" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await
        }
    };
    let run = |extra: serde_json::Value| {
        let mut run =
            row(json!({"projectId": PROJECT, "userNotificationEventType": "Incident Created"}));
        if let serde_json::Value::Object(extra) = extra {
            run.extend(extra);
        }
        run
    };

    // A person's run names its policy, and is no test page.
    assert_eq!(
        service
            .create(runs, run(json!({})), &member(USER_A), vec![])
            .await
            .map(drop),
        refused(ON_CALL_POLICY_REQUIRED_MESSAGE)
    );
    assert_eq!(
        service
            .create(
                runs,
                run(
                    json!({"onCallDutyPolicyId": POLICY, "userNotificationEventType": "Test Page"})
                ),
                &member(USER_A),
                vec![],
            )
            .await
            .map(drop),
        refused(ON_CALL_TEST_PAGE_STARTED_ELSEWHERE_MESSAGE)
    );

    // Started by hand: scheduled, by the person, the first time.
    let by_hand = service
        .create(
            runs,
            run(json!({"onCallDutyPolicy": {"_id": POLICY}, "onCallDutyPolicyId": POLICY})),
            &member(USER_A),
            vec![],
        )
        .await?;
    assert_eq!(
        stored(by_hand.record).await?,
        (
            "Scheduled".to_string(),
            "Scheduled.".to_string(),
            Some(Uuid::parse_str(USER_A)?),
            1,
            None
        )
    );

    // OneUptime's own direct page names no policy; one that pages later waits, saying when.
    let root = InteractionProps::root();
    let direct = service.create(runs, run(json!({})), &root, vec![]).await?;
    assert_eq!(
        stored(direct.record).await?,
        (
            "Scheduled".to_string(),
            "Scheduled.".to_string(),
            None,
            1,
            None
        )
    );
    let later = chrono::Utc::now() + chrono::Duration::hours(3);
    let waiting = service
        .create(
            runs,
            run(json!({"onCallDutyPolicyId": POLICY, "status": "Executing", "statusMessage": "Paging", "pagingStartsAt": later.to_rfc3339()})),
            &root,
            vec![],
        )
        .await?;
    let (status, message, _, _, paging_starts_at) = stored(waiting.record).await?;
    assert_eq!(status, "Waiting");
    assert!(
        message.starts_with("Waiting. Paging starts ") && message.ends_with(" (UTC)."),
        "{message}"
    );
    assert_eq!(
        paging_starts_at.map(|at| at.timestamp()),
        Some(later.timestamp())
    );
    let held = service
        .create(
            runs,
            run(json!({"onCallDutyPolicyId": POLICY, "status": "Waiting", "statusMessage": "Held for the AI.", "pagingStartsAt": later.to_rfc3339()})),
            &root,
            vec![],
        )
        .await?;
    assert_eq!(stored(held.record).await?.1, "Held for the AI.");

    // A wait that is over, or none at all, pages now.
    let earlier = chrono::Utc::now() - chrono::Duration::hours(3);
    let over = service
        .create(
            runs,
            run(json!({"onCallDutyPolicyId": POLICY, "status": "Waiting", "statusMessage": "Held", "pagingStartsAt": earlier.to_rfc3339(), "aiHoldOutcome": "Held"})),
            &root,
            vec![],
        )
        .await?;
    assert_eq!(
        stored(over.record).await?,
        (
            "Scheduled".to_string(),
            "Scheduled.".to_string(),
            None,
            1,
            None
        )
    );

    // An archived policy's run is written, saying why it paged no one.
    let archived = service
        .create(
            runs,
            run(json!({"onCallDutyPolicyId": ARCHIVED_POLICY})),
            &root,
            vec![],
        )
        .await?;
    let (status, message, ..) = stored(archived.record).await?;
    assert_eq!(
        (status.as_str(), message.as_str()),
        ("Error", ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE)
    );

    // A policy that is no id is no archived policy: the write fails as the id does.
    assert!(service
        .create(
            runs,
            run(json!({"onCallDutyPolicyId": "not-an-id"})),
            &root,
            vec![]
        )
        .await
        .is_err());
    Ok(())
}

/// `UserOnCallLogService.onUpdateSuccess`: a page's status is told to the step of the run
/// that paged the person, unless the step already says what became of the page.
#[tokio::test]
async fn a_page_s_status_is_its_step_s_unless_the_step_says_more() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    let step = |n: u8| {
        format!("c{n}c{n}c{n}c{n}-{n}{n}{n}{n}-4{n}{n}{n}-8{n}{n}{n}-{n}{n}{n}{n}{n}{n}{n}{n}{n}{n}{n}{n}")
    };
    let page = |n: u8| {
        format!("d{n}d{n}d{n}d{n}-{n}{n}{n}{n}-4{n}{n}{n}-8{n}{n}{n}-{n}{n}{n}{n}{n}{n}{n}{n}{n}{n}{n}{n}")
    };
    let steps_now = [
        "Executing",
        "Successfully Acknowledged",
        "Passed On",
        "Skipped",
        "Executing",
        "Executing",
    ];
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "status", "statusMessage", "userNotificationEventType", "version") VALUES ('{RUN}', '{PROJECT}', 'Executing', 'Running', 'Incident Created', 1)"#
    )))
    .execute(&pool)
    .await?;
    for (at, status) in steps_now.iter().enumerate() {
        let n = u8::try_from(at + 1)?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "projectId", "onCallDutyPolicyExecutionLogId", "userNotificationEventType", "statusMessage", "status", "version") VALUES ('{}', '{PROJECT}', '{RUN}', 'Incident Created', 'Paging', '{status}', 1)"#,
            step(n)
        )))
        .execute(&pool)
        .await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "UserOnCallLog" ("_id", "projectId", "userId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userNotificationEventType", "statusMessage", "status", "version") VALUES ('{}', '{PROJECT}', '{USER_A}', '{RUN}', '{}', 'Incident Created', 'Paging', 'Executing', 1)"#,
            page(n),
            step(n)
        )))
        .execute(&pool)
        .await?;
    }
    let service = service(&pool)?;
    let pages = find_table("UserOnCallLog").ok_or("no table")?;
    let root = InteractionProps::root();
    let tell = |n: u8, data: serde_json::Value| {
        let service = &service;
        let root = &root;
        let id = Uuid::parse_str(&page(n)).unwrap_or_default();
        async move {
            service
                .update_one_by_id(pages, id, row(data), None, root)
                .await
        }
    };
    let step_of = |n: u8| {
        let pool = pool.clone();
        let id = Uuid::parse_str(&step(n)).unwrap_or_default();
        async move {
            sqlx::query_as::<_, (String, String)>(
                r#"SELECT "status", "statusMessage" FROM "OnCallDutyPolicyExecutionLogTimeline" WHERE "_id" = $1"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await
        }
    };
    let says = |status: &str, message: &str| (status.to_string(), message.to_string());

    // Sent: the step says so, in the page's words.
    tell(
        1,
        json!({"status": "Completed", "statusMessage": "Sent by SMS."}),
    )
    .await?;
    assert_eq!(step_of(1).await?, says("Notification Sent", "Sent by SMS."));
    // A message alone tells the step nothing.
    tell(1, json!({"statusMessage": "Delivered."})).await?;
    assert_eq!(step_of(1).await?, says("Notification Sent", "Sent by SMS."));
    // An acknowledged step is not told it was sent; a step passed on from stays passed on.
    tell(2, json!({"status": "Completed", "statusMessage": "Sent."})).await?;
    assert_eq!(
        step_of(2).await?,
        says("Successfully Acknowledged", "Paging")
    );
    tell(3, json!({"status": "Executing"})).await?;
    assert_eq!(step_of(3).await?, says("Passed On", "Paging"));
    // Only a step that reached its person is passed on.
    tell(
        4,
        json!({"status": "Passed On", "statusMessage": "Passed on."}),
    )
    .await?;
    assert_eq!(step_of(4).await?, says("Skipped", "Paging"));
    tell(
        5,
        json!({"status": "Passed On", "statusMessage": "Passed on."}),
    )
    .await?;
    assert_eq!(step_of(5).await?, says("Passed On", "Passed on."));
    // Every other status a page has is its step's.
    for (page_status, step_status) in [
        ("Scheduled", "Started"),
        ("Started", "Started"),
        ("Executing", "Executing"),
        ("Already Paged", "Already Paged"),
        ("Error", "Error"),
    ] {
        tell(6, json!({"status": page_status})).await?;
        assert_eq!(step_of(6).await?.0, step_status);
    }
    // A status no page has is refused.
    assert_eq!(
        tell(6, json!({"status": "Bogus"})).await,
        Err(DbError::BadData("Invalid status".to_string()))
    );
    Ok(())
}
