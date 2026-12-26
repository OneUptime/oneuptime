//! A cloud cost report's hooks, run by `PgService` over a real PostgreSQL
//! holding the Node release's schema (`OU_TEST_PG_URL`; skipped without it
//! unless `OU_TEST_REQUIRE_SERVICES=1`): what a report is of, who it goes
//! to and when it next goes out, as Node's `CloudCostReportService` keeps
//! them.

use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Timelike, Utc, Weekday};
use ou_db_pg::testing::store_record;
use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor,
    UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::cloud_cost_report::{
    CLOUD_COST_REPORT_INTERVAL_PROBLEM, CLOUD_COST_REPORT_OUTSIDE_API_KEY_REFUSAL,
    CLOUD_COST_REPORT_OUTSIDE_REFUSAL,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use ou_tz::Tz;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const ACCOUNT: &str = "22222222-2222-4222-8222-222222222222";
const ADMIN: &str = "33333333-3333-4333-8333-333333333333";
const EDITOR: &str = "44444444-4444-4444-8444-444444444444";
/// The lists of where a report goes outside the project.
const OUTSIDE: [&str; 3] = [
    "emailAddresses",
    "slackChannelNames",
    "microsoftTeamsChannelNames",
];

fn reports() -> Result<&'static PgTableDescriptor, String> {
    find_pg_table("CloudCostReport").ok_or_else(|| "no table CloudCostReport".to_string())
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// `data`, a report of the project.
fn report(data: Value) -> PgRow {
    let mut data = row(data);
    data.insert("projectId".to_string(), json!(PROJECT));
    data
}

fn every(interval_type: &str) -> Value {
    json!({"_type": "Recurring", "value": {"intervalType": interval_type, "intervalCount": 1}})
}

/// A service with this crate's hooks over `pool` - reading people's time
/// zones through it - which holds a project, one of its cloud accounts, a
/// Cloud admin in Kolkata and a member who may only edit cloud resources.
async fn seeded(pool: &PgPool) -> Result<PgService, Box<dyn std::error::Error>> {
    let statements = [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"CloudAccount\" (_id, version, \"projectId\", name, provider, \"accountId\") VALUES ('{ACCOUNT}', 1, '{PROJECT}', 'Prod', 'AWS', 'prod-account')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug, timezone) VALUES ('{ADMIN}', 1, 'admin@example.com', 'admin', 'Asia/Calcutta'), ('{EDITOR}', 1, 'editor@example.com', 'editor', NULL)"),
    ];
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new().with_postgres(pool.clone());
    register_model_hooks(&mut hooks, &deps)?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        config,
    ))
}

/// `user`, signed in to the project with `permissions`.
fn member(user: &str, permissions: &[&str]) -> InteractionProps {
    let mut props = InteractionProps::for_user(user, Some(PROJECT));
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: permissions
                .iter()
                .map(|permission| UserPermission::allow(*permission))
                .collect(),
            ..UserTenantAccessPermission::default()
        },
    );
    props
}

/// Creates `data` as `props`, and returns the report's id.
async fn create_as(
    service: &PgService,
    data: PgRow,
    props: &InteractionProps,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let created = service.create(reports()?, data, props, vec![]).await?;
    let id = created.record.get("_id").and_then(Value::as_str);
    Ok(Uuid::parse_str(id.ok_or("no _id")?)?)
}

async fn create(service: &PgService, data: PgRow) -> Result<Uuid, Box<dyn std::error::Error>> {
    create_as(service, data, &InteractionProps::root()).await
}

/// Why a create of `data` is refused; an error when it is not refused so.
async fn create_refusal(
    service: &PgService,
    data: PgRow,
) -> Result<String, Box<dyn std::error::Error>> {
    match service
        .create(reports()?, data, &InteractionProps::root(), vec![])
        .await
    {
        Err(DbError::BadData(message)) => Ok(message),
        Err(other) => Err(format!("refused otherwise: {other}").into()),
        Ok(created) => Err(format!("created {:?}", created.record).into()),
    }
}

async fn update(service: &PgService, id: Uuid, data: Value) -> Result<u64, DbError> {
    update_as(service, id, data, &InteractionProps::root()).await
}

async fn update_as(
    service: &PgService,
    id: Uuid,
    data: Value,
    props: &InteractionProps,
) -> Result<u64, DbError> {
    let update_by = UpdateBy::new(
        row(json!({"_id": id.to_string()})),
        row(data),
        props.clone(),
    );
    service
        .update_by(reports().map_err(DbError::BadData)?, update_by)
        .await
}

/// Who set the addresses and channels of the report `id`.
async fn setter_of(pool: &PgPool, id: Uuid) -> Result<Option<String>, sqlx::Error> {
    text_of(pool, "outsideRecipientsSetByUserId", id).await
}

async fn update_refusal(
    service: &PgService,
    id: Uuid,
    data: Value,
) -> Result<String, Box<dyn std::error::Error>> {
    match update(service, id, data).await {
        Err(DbError::BadData(message)) => Ok(message),
        Err(other) => Err(format!("refused otherwise: {other}").into()),
        Ok(written) => Err(format!("wrote {written}").into()),
    }
}

/// The text of `column` of the report `id`, as PostgreSQL casts it.
async fn text_of(pool: &PgPool, column: &str, id: Uuid) -> Result<Option<String>, sqlx::Error> {
    let sql = format!("SELECT \"{column}\"::text FROM \"CloudCostReport\" WHERE _id = $1");
    let (text,): (Option<String>,) = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok(text)
}

async fn json_of(
    pool: &PgPool,
    column: &str,
    id: Uuid,
) -> Result<Value, Box<dyn std::error::Error>> {
    let text = text_of(pool, column, id).await?;
    Ok(serde_json::from_str(text.as_deref().unwrap_or("null"))?)
}

async fn time_of(
    pool: &PgPool,
    column: &str,
    id: Uuid,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    let sql = format!("SELECT \"{column}\" FROM \"CloudCostReport\" WHERE _id = $1");
    let (at,): (Option<DateTime<Utc>>,) = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok(at)
}

/// The first `hour`:00 UTC on a day of `day_of_month` (every month) or of
/// `weekday` (every week) after `now`, worked out on the calendar.
fn next_utc(
    now: DateTime<Utc>,
    hour: u32,
    matches: impl Fn(NaiveDate) -> bool,
) -> Option<DateTime<Utc>> {
    (0..62).find_map(|days| {
        let day = (now + Duration::days(days)).date_naive();
        let at = Utc.from_utc_datetime(&day.and_hms_opt(hour, 0, 0)?);
        (matches(day) && at > now).then_some(at)
    })
}

#[tokio::test]
async fn a_new_report_goes_out_first_when_it_was_set_to() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;

    // A first send to come is the next send; the one the write sends is not kept.
    let id = create(
        &service,
        report(json!({
            "name": "Monthly costs",
            "recurringInterval": every("Month"),
            "sendFirstReportAt": "2030-01-01T14:00:00.000Z",
            "timezone": "America/New_York",
            "nextSendAt": "2020-01-01T00:00:00.000Z",
        })),
    )
    .await?;
    let first = Utc.with_ymd_and_hms(2030, 1, 1, 14, 0, 0).single();
    assert_eq!(time_of(&pool, "nextSendAt", id).await?, first);
    assert_eq!(
        text_of(&pool, "scope", id).await?.as_deref(),
        Some("AllAccounts")
    );
    assert_eq!(
        text_of(&pool, "period", id).await?.as_deref(),
        Some("LastWeek")
    );
    assert_eq!(
        text_of(&pool, "isSentToGroupTeams", id).await?.as_deref(),
        Some("false")
    );

    // A first send gone by: the next one of its schedule after now.
    let now = Utc::now();
    let id = create(
        &service,
        report(json!({
            "name": "Weekly costs",
            "recurringInterval": every("Week"),
            "sendFirstReportAt": "2020-01-06T09:00:00.000Z",
            "timezone": "UTC",
        })),
    )
    .await?;
    let next = time_of(&pool, "nextSendAt", id).await?;
    assert_eq!(next, next_utc(now, 9, |day| day.weekday() == Weekday::Mon));
    Ok(())
}

#[tokio::test]
async fn a_report_with_no_schedule_goes_out_each_monday_at_nine_where_its_creator_is() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;

    let admin = member(ADMIN, &["ProjectAdmin"]);
    let id = create_as(&service, report(json!({"name": "Costs"})), &admin).await?;
    // The zone in the creator's profile, by its name now.
    assert_eq!(
        text_of(&pool, "timezone", id).await?.as_deref(),
        Some("Asia/Kolkata")
    );
    assert_eq!(
        json_of(&pool, "recurringInterval", id).await?,
        every_stored("Week")
    );
    let first = time_of(&pool, "sendFirstReportAt", id)
        .await?
        .ok_or("no first send")?;
    let local = first.with_timezone(&"Asia/Kolkata".parse::<Tz>()?);
    assert_eq!(
        (local.weekday(), local.hour(), local.minute()),
        (Weekday::Mon, 9, 0)
    );
    assert!(first > Utc::now() && first < Utc::now() + Duration::days(8));
    assert_eq!(time_of(&pool, "nextSendAt", id).await?, Some(first));

    // Through a key, or as OneUptime: UTC. A project's reports have names of their own.
    let id = create(&service, report(json!({"name": "Costs as OneUptime"}))).await?;
    assert_eq!(
        text_of(&pool, "timezone", id).await?.as_deref(),
        Some("UTC")
    );
    Ok(())
}

fn every_stored(interval_type: &str) -> Value {
    json!({
        "_type": "Recurring",
        "value": {"intervalType": interval_type, "intervalCount": {"_type": "PositiveNumber", "value": 1}}
    })
}

#[tokio::test]
async fn a_report_is_refused_what_node_refuses() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;

    let refusals = [
        (json!({"name": "  "}), "Name the report: its emails' subject."),
        (
            json!({"name": "Costs", "recurringInterval": every("Day")}),
            CLOUD_COST_REPORT_INTERVAL_PROBLEM,
        ),
        (
            json!({"name": "Costs", "scope": "Account"}),
            "A report of one account needs its account: send cloudAccountId.",
        ),
        (
            json!({"name": "Costs", "scope": "AllAccounts", "isSentToGroupTeams": true}),
            "Only a report of a cost view sends each group's team its own section.",
        ),
        (
            json!({"name": "Costs", "period": "LastYear"}),
            "Send period as LastWeek, LastMonth or MonthToDate.",
        ),
        (
            json!({"name": "Costs", "emailAddresses": "cfo@example.com, finance"}),
            "\"finance\" is not an email address. Write each address as name@example.com.",
        ),
        (
            json!({"name": "Costs", "timezone": "Mars/Olympus"}),
            "timezone is not a time zone. Send an IANA time zone name, such as \"Europe/Berlin\", \"America/New_York\" or \"UTC\". The summary goes out at the same time of day there all year.",
        ),
    ];
    for (data, refusal) in refusals {
        assert_eq!(create_refusal(&service, report(data)).await?, refusal);
    }

    // A report of one account keeps that account alone.
    let id = create(
        &service,
        report(json!({"name": "Prod", "scope": "Account", "cloudAccountId": ACCOUNT})),
    )
    .await?;
    assert_eq!(
        text_of(&pool, "cloudAccountId", id).await?.as_deref(),
        Some(ACCOUNT)
    );
    assert_eq!(
        update_refusal(&service, id, json!({"isSentToGroupTeams": true})).await?,
        "Only a report of a cost view sends each group's team its own section."
    );
    assert_eq!(
        update_refusal(&service, id, json!({"cloudAccountId": null})).await?,
        "A report of one account needs its account: send cloudAccountId."
    );
    update(&service, id, json!({"scope": "AllAccounts"})).await?;
    assert_eq!(text_of(&pool, "cloudAccountId", id).await?, None);
    Ok(())
}

#[tokio::test]
async fn only_a_cloud_admin_sends_a_report_outside_the_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;

    let editor = member(
        EDITOR,
        &[
            "CreateCloudResource",
            "EditCloudResource",
            "ReadCloudResource",
        ],
    );
    let outside = report(json!({"name": "Costs", "slackChannelNames": "#costs"}));
    match service.create(reports()?, outside, &editor, vec![]).await {
        Err(DbError::NotAuthorized(message)) => {
            assert_eq!(message, CLOUD_COST_REPORT_OUTSIDE_REFUSAL);
        }
        other => return Err(format!("not refused: {other:?}").into()),
    }
    // Without anyone outside, the editor makes it.
    let id = create_as(&service, report(json!({"name": "Costs"})), &editor).await?;
    assert_eq!(
        text_of(&pool, "outsideRecipientsSetByUserId", id).await?,
        None
    );
    // A project's reports have names of their own.

    let admin = member(ADMIN, &["ProjectAdmin"]);
    let id = create_as(
        &service,
        report(json!({
            "name": "Costs for finance",
            "emailAddresses": "CFO@Example.com; cfo@example.com",
            "microsoftTeamsChannelNames": ["Costs", "#costs", " finance "],
            "microsoftTeamsTeamName": "  ",
        })),
        &admin,
    )
    .await?;
    assert_eq!(
        json_of(&pool, "emailAddresses", id).await?,
        json!(["cfo@example.com"])
    );
    assert_eq!(
        json_of(&pool, "microsoftTeamsChannelNames", id).await?,
        json!(["Costs", "finance"])
    );
    assert_eq!(text_of(&pool, "microsoftTeamsTeamName", id).await?, None);
    assert_eq!(
        text_of(&pool, "outsideRecipientsSetByUserId", id)
            .await?
            .as_deref(),
        Some(ADMIN)
    );

    // Taking them all away forgets who set them.
    update(
        &service,
        id,
        json!({"emailAddresses": [], "microsoftTeamsChannelNames": []}),
    )
    .await?;
    assert_eq!(
        text_of(&pool, "outsideRecipientsSetByUserId", id).await?,
        None
    );
    Ok(())
}

/// A report a Cloud admin sends to addresses and channels, changed by a person who may only
/// change reports, and through an API key: the rest of it as they like, sent with the three
/// lists as they were, as the Dashboard sends them, and with some of them taken away.
#[tokio::test]
async fn a_report_that_goes_outside_is_changed_by_who_may_change_a_report() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let admin = member(ADMIN, &["CloudAdmin"]);
    let editor = member(EDITOR, &["EditCloudResource", "ReadCloudResource"]);
    let mut key = InteractionProps::for_api_key(PROJECT, Uuid::new_v4().to_string(), Some("CI"));
    key.user_tenant_access_permission
        .clone_from(&admin.user_tenant_access_permission);
    let outside = json!({
        "emailAddresses": ["cfo@example.com", "books@example.com"],
        "slackChannelNames": ["#costs"],
        "microsoftTeamsChannelNames": ["Finance"],
        "microsoftTeamsTeamName": "Engineering",
    });
    let with = |changes: Value| {
        let mut data = row(outside.clone());
        data.extend(row(changes));
        data
    };
    let new = report(Value::Object(with(json!({
        "name": "Costs",
        "recurringInterval": every("Week"),
        "sendFirstReportAt": "2020-01-06T09:00:00.000Z",
        "timezone": "UTC",
    }))));
    let id = create_as(&service, new, &admin).await?;
    assert_eq!(setter_of(&pool, id).await?.as_deref(), Some(ADMIN));

    // Its name and its day, by the person, and its period, by the key.
    let now = Utc::now();
    let renamed = with(json!({
        "name": "Costs of the week",
        "sendFirstReportAt": "2020-01-07T09:00:00.000Z",
    }));
    assert_eq!(
        update_as(&service, id, Value::Object(renamed), &editor).await?,
        1
    );
    let by_key = with(json!({"period": "LastMonth"}));
    assert_eq!(
        update_as(&service, id, Value::Object(by_key), &key).await?,
        1
    );
    assert_eq!(
        text_of(&pool, "name", id).await?.as_deref(),
        Some("Costs of the week")
    );
    assert_eq!(
        text_of(&pool, "period", id).await?.as_deref(),
        Some("LastMonth")
    );
    assert_eq!(
        time_of(&pool, "nextSendAt", id).await?,
        next_utc(now, 9, |day| day.weekday() == Weekday::Tue)
    );
    for column in OUTSIDE {
        assert_eq!(json_of(&pool, column, id).await?, outside[column]);
    }
    assert_eq!(setter_of(&pool, id).await?.as_deref(), Some(ADMIN));

    // One more address or channel, or the same channel in another team, is a Cloud admin's.
    for added in [
        json!({"emailAddresses": ["cfo@example.com", "press@example.com"]}),
        json!({"slackChannelNames": ["#costs", "#everyone"]}),
        json!({"microsoftTeamsTeamName": "Everyone"}),
    ] {
        for (person, refusal) in [
            (&editor, CLOUD_COST_REPORT_OUTSIDE_REFUSAL),
            (&key, CLOUD_COST_REPORT_OUTSIDE_API_KEY_REFUSAL),
        ] {
            let data = Value::Object(with(added.clone()));
            match update_as(&service, id, data, person).await {
                Err(DbError::NotAuthorized(message)) => assert_eq!(message, refusal, "{added}"),
                other => return Err(format!("{added} is not refused: {other:?}").into()),
            }
        }
    }

    // No address is left, and its channels keep who set them.
    update_as(&service, id, json!({"emailAddresses": []}), &key).await?;
    assert_eq!(json_of(&pool, "emailAddresses", id).await?, json!([]));
    assert_eq!(
        json_of(&pool, "slackChannelNames", id).await?,
        json!(["#costs"])
    );
    assert_eq!(setter_of(&pool, id).await?.as_deref(), Some(ADMIN));
    let mut one_channel = with(json!({"emailAddresses": [], "slackChannelNames": []}));
    update_as(&service, id, Value::Object(one_channel.clone()), &editor).await?;
    assert_eq!(setter_of(&pool, id).await?.as_deref(), Some(ADMIN));
    one_channel.insert("microsoftTeamsChannelNames".to_string(), json!([]));
    update_as(&service, id, Value::Object(one_channel), &editor).await?;
    assert_eq!(setter_of(&pool, id).await?, None);
    Ok(())
}

/// Addresses and channels stay whose they are when another Cloud admin saves them as they were,
/// while that person may send outside the project. Once they no longer may, or nobody is known,
/// they are the Cloud admin's who saves them again, as the report's page asks.
#[tokio::test]
async fn addresses_and_channels_are_saved_again_for_who_no_longer_may_set_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let team = Uuid::new_v4();
    for (table, record) in [
        ("Team", json!({"name": "Cloud", "slug": "cloud"})),
        (
            "TeamMember",
            json!({"teamId": team, "userId": ADMIN, "hasAcceptedInvitation": true}),
        ),
        (
            "TeamPermission",
            json!({"teamId": team, "permission": "CloudAdmin"}),
        ),
    ] {
        let mut record = row(record);
        record.insert("_id".to_string(), json!(team));
        record.insert("version".to_string(), json!(1));
        record.insert("projectId".to_string(), json!(PROJECT));
        store_record(&pool, table, &record).await?;
    }
    let admin = member(ADMIN, &["CloudAdmin"]);
    let id = create_as(
        &service,
        report(json!({"name": "Costs", "slackChannelNames": ["#costs"]})),
        &admin,
    )
    .await?;
    let saved_by = async |props: &InteractionProps| {
        let data = json!({"slackChannelNames": ["#costs"], "emailAddresses": []});
        update_as(&service, id, data, props).await
    };

    let other_admin = member(EDITOR, &["ProjectAdmin"]);
    saved_by(&other_admin).await?;
    assert_eq!(setter_of(&pool, id).await?.as_deref(), Some(ADMIN));
    sqlx::query(r#"DELETE FROM "TeamPermission" WHERE "teamId" = $1"#)
        .bind(team)
        .execute(&pool)
        .await?;
    let editor = member(EDITOR, &["EditCloudResource", "ReadCloudResource"]);
    saved_by(&editor).await?;
    assert_eq!(setter_of(&pool, id).await?.as_deref(), Some(ADMIN));
    saved_by(&other_admin).await?;
    assert_eq!(setter_of(&pool, id).await?.as_deref(), Some(EDITOR));

    sqlx::query(
        r#"UPDATE "CloudCostReport" SET "outsideRecipientsSetByUserId" = NULL WHERE _id = $1"#,
    )
    .bind(id)
    .execute(&pool)
    .await?;
    saved_by(&editor).await?;
    assert_eq!(setter_of(&pool, id).await?, None);
    saved_by(&admin).await?;
    assert_eq!(setter_of(&pool, id).await?.as_deref(), Some(ADMIN));
    Ok(())
}

#[tokio::test]
async fn a_changed_schedule_or_a_report_turned_on_gets_its_next_send_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;

    let id = create(
        &service,
        report(json!({
            "name": "Costs",
            "recurringInterval": every("Week"),
            "sendFirstReportAt": "2020-01-06T09:00:00.000Z",
            "timezone": "UTC",
        })),
    )
    .await?;

    // Every month from the first send: the 6th, at 09:00.
    let now = Utc::now();
    update(&service, id, json!({"recurringInterval": every("Month")})).await?;
    assert_eq!(
        time_of(&pool, "nextSendAt", id).await?,
        next_utc(now, 9, |day| day.day() == 6)
    );
    assert_eq!(
        update_refusal(&service, id, json!({"recurringInterval": every("Year")})).await?,
        CLOUD_COST_REPORT_INTERVAL_PROBLEM
    );

    // A write that leaves the schedule as it was leaves the next send too.
    sqlx::query(
        r#"UPDATE "CloudCostReport" SET "nextSendAt" = '2021-03-06T09:00:00Z' WHERE _id = $1"#,
    )
    .bind(id)
    .execute(&pool)
    .await?;
    update(&service, id, json!({"name": "Renamed", "isEnabled": false})).await?;
    let kept = Utc.with_ymd_and_hms(2021, 3, 6, 9, 0, 0).single();
    assert_eq!(time_of(&pool, "nextSendAt", id).await?, kept);

    // Turned on again: its next send after now, not the one it missed.
    let now = Utc::now();
    update(&service, id, json!({"isEnabled": true})).await?;
    assert_eq!(
        time_of(&pool, "nextSendAt", id).await?,
        next_utc(now, 9, |day| day.day() == 6)
    );
    Ok(())
}
