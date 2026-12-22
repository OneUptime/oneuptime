//! `UserOnCallShiftReminderLogService`: the shift-reminder ledger, written by OneUptime's
//! reminder worker alone, each claim normalised to the key its unique index holds.

use crate::common::{member, row, service, TestResult, PROJECT, USER_A};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps};
use ou_domain_incidents::hooks::SHIFT_REMINDER_LOGS_WORKER_ONLY_MESSAGE;
use serde_json::{json, Value};
use uuid::Uuid;

const SCHEDULE: &str = "66666666-6666-4666-8666-666666666666";

/// The schedule the claims are about.
async fn schedule(pool: &sqlx::PgPool) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone",
               "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{SCHEDULE}', '{PROJECT}', 'Primary', 'primary', 'UTC', 1, 'User', now(), now())"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

/// A claim of `kind`, for the shift starting at `starts_at`.
fn claim(kind: &str, starts_at: &str) -> Value {
    json!({
        "projectId": PROJECT,
        "userId": USER_A,
        "onCallDutyPolicyScheduleId": SCHEDULE,
        "shiftStartsAt": starts_at,
        "kind": kind,
    })
}

/// What the ledger holds of the claim `id`: its shift's start, lead time and claim time.
async fn stored(
    pool: &sqlx::PgPool,
    id: &Value,
) -> Result<(DateTime<Utc>, i32, DateTime<Utc>), Box<dyn std::error::Error>> {
    let id = Uuid::parse_str(id.as_str().ok_or("no _id")?)?;
    Ok(sqlx::query_as(
        r#"SELECT "shiftStartsAt", "minutesBeforeShift", "claimedAt" FROM "UserOnCallShiftReminderLog" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

/// The moment `text` names.
fn at(text: &str) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

#[tokio::test]
async fn the_reminder_worker_writes_claims_normalised_to_their_key() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    schedule(&pool).await?;
    let service = service(&pool)?;
    let logs = find_table("UserOnCallShiftReminderLog").ok_or("no table")?;
    let root = InteractionProps::root();
    let before = Utc::now() - Duration::seconds(5);

    // A reminder: its shift's start to the minute, its lead time read from text, claimed now.
    let mut data = claim("reminder", "2026-03-01T09:30:42.517Z");
    data["minutesBeforeShift"] = json!(" 30 ");
    let created = service.create(logs, row(data), &root, vec![]).await?;
    let (starts_at, minutes, claimed_at) = stored(&pool, &created.record["_id"]).await?;
    assert_eq!(starts_at, at("2026-03-01T09:30:00Z")?);
    assert_eq!(minutes, 30);
    assert!(claimed_at >= before && claimed_at <= Utc::now());

    // A change notice: no lead time is 0, and the claim time the worker gives is kept. Its
    // project is the request's when the claim names none.
    let mut data = claim("reassigned", "2026-03-01T09:30:00Z");
    data["claimedAt"] = json!("2026-02-28T08:00:00.000Z");
    data.as_object_mut().ok_or("no object")?.remove("projectId");
    let mut in_project = InteractionProps::root();
    in_project.tenant_id = Some(PROJECT.to_string());
    let created = service.create(logs, row(data), &in_project, vec![]).await?;
    let (_, minutes, claimed_at) = stored(&pool, &created.record["_id"]).await?;
    assert_eq!(minutes, 0);
    assert_eq!(claimed_at, at("2026-02-28T08:00:00Z")?);

    // The same reminder computed a few seconds apart collides on the unique index.
    let mut data = claim("reminder", "2026-03-01T09:30:05.000Z");
    data["minutesBeforeShift"] = json!(30);
    let duplicate = service.create(logs, row(data), &root, vec![]).await;
    assert!(duplicate.is_err(), "{duplicate:?}");
    let (count,): (i64,) = sqlx::query_as(r#"SELECT count(*) FROM "UserOnCallShiftReminderLog""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 2);
    Ok(())
}

#[tokio::test]
async fn a_claim_names_its_person_schedule_shift_and_kind() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    schedule(&pool).await?;
    let service = service(&pool)?;
    let logs = find_table("UserOnCallShiftReminderLog").ok_or("no table")?;
    let root = InteractionProps::root();
    let refused = |message: &str| DbError::BadData(message.to_string());

    let mut no_project = claim("reminder", "2026-03-01T09:30:00Z");
    no_project
        .as_object_mut()
        .ok_or("no object")?
        .remove("projectId");
    let cases = [
        (no_project, "projectId is required".to_string()),
        (
            json!({"projectId": PROJECT, "onCallDutyPolicyScheduleId": SCHEDULE}),
            "userId is required".to_string(),
        ),
        (
            json!({"projectId": PROJECT, "userId": USER_A, "shiftStartsAt": "2026-03-01T09:30:00Z"}),
            "onCallDutyPolicyScheduleId is required".to_string(),
        ),
        (
            json!({"projectId": PROJECT, "userId": USER_A, "onCallDutyPolicyScheduleId": SCHEDULE, "shiftStartsAt": ""}),
            "shiftStartsAt is required".to_string(),
        ),
        (
            claim("Reminder", "2026-03-01T09:30:00Z"),
            "kind must be one of: reminder, catch-up, reassigned".to_string(),
        ),
        (
            claim("", "2026-03-01T09:30:00Z"),
            "kind must be one of: reminder, catch-up, reassigned".to_string(),
        ),
    ];
    for (data, message) in cases {
        let created = service.create(logs, row(data), &root, vec![]).await;
        assert_eq!(created.err(), Some(refused(&message)));
    }
    let mut negative = claim("catch-up", "2026-03-01T09:30:00Z");
    negative["minutesBeforeShift"] = json!(-15);
    assert_eq!(
        service
            .create(logs, row(negative), &root, vec![])
            .await
            .err(),
        Some(refused(
            "minutesBeforeShift must be a whole number of minutes, 0 or more."
        ))
    );
    // A start Node reads as no date is written as it came, and the write fails on it.
    let unreadable = service
        .create(logs, row(claim("catch-up", "soon")), &root, vec![])
        .await;
    assert!(unreadable.is_err(), "{unreadable:?}");
    let (count,): (i64,) = sqlx::query_as(r#"SELECT count(*) FROM "UserOnCallShiftReminderLog""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
async fn nobody_but_oneuptime_writes_the_ledger() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    schedule(&pool).await?;
    let service = service(&pool)?;
    let logs = find_table("UserOnCallShiftReminderLog").ok_or("no table")?;
    let root = InteractionProps::root();
    let worker_only =
        || DbError::NotAuthorized(SHIFT_REMINDER_LOGS_WORKER_ONLY_MESSAGE.to_string());
    let created = service
        .create(
            logs,
            row(claim("reminder", "2026-03-01T09:30:00Z")),
            &root,
            vec![],
        )
        .await?;
    let id = Uuid::parse_str(created.record["_id"].as_str().ok_or("no _id")?)?;

    // A master admin passes the table's permissions, which list nobody, and is refused here.
    let mut master_admin = member(USER_A);
    master_admin.is_master_admin = true;
    let create = service
        .create(
            logs,
            row(claim("catch-up", "2026-03-01T10:30:00Z")),
            &master_admin,
            vec![],
        )
        .await;
    assert_eq!(create.err(), Some(worker_only()));
    let sent = row(json!({"sentAt": "2026-03-01T09:00:00.000Z"}));
    let update = service
        .update_one_by_id(logs, id, sent.clone(), None, &master_admin)
        .await;
    assert_eq!(update.err(), Some(worker_only()));
    let delete = service
        .delete_one_by_id(logs, id, false, &master_admin)
        .await;
    assert_eq!(delete.err(), Some(worker_only()));
    // A member of the project is refused by the table's permissions before.
    let member_create = service
        .create(
            logs,
            row(claim("catch-up", "2026-03-01T10:30:00Z")),
            &member(USER_A),
            vec![],
        )
        .await;
    assert!(matches!(member_create, Err(DbError::NotAuthorized(_))));

    // OneUptime stamps and removes its claims.
    assert_eq!(
        service
            .update_one_by_id(logs, id, sent, None, &root)
            .await?,
        1
    );
    let (sent_at,): (Option<DateTime<Utc>>,) =
        sqlx::query_as(r#"SELECT "sentAt" FROM "UserOnCallShiftReminderLog" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(sent_at, Some(at("2026-03-01T09:00:00Z")?));
    assert_eq!(service.delete_one_by_id(logs, id, false, &root).await?, 1);
    Ok(())
}
