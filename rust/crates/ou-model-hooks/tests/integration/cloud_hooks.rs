//! The hooks `ou-model-hooks` registers, run by `PgService` over a real PostgreSQL holding
//! the Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): what each refuses, and what each writes, as Node's does.

use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_model_hooks::required_tags::CloudRequiredTagHooks;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const ACCOUNT: &str = "22222222-2222-4222-8222-222222222222";
const OTHER_ACCOUNT: &str = "33333333-3333-4333-8333-333333333333";
const OPENSTACK: &str = "44444444-4444-4444-8444-444444444444";
const VIEW: &str = "55555555-5555-4555-8555-555555555555";
const GROUP: &str = "66666666-6666-4666-8666-666666666666";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// `data`, in the project.
fn of_project(data: Value) -> PgRow {
    let mut data = row(data);
    data.insert("projectId".to_string(), json!(PROJECT));
    data
}

/// A service with this crate's hooks over `pool`, which holds a project, two of its cloud
/// accounts, an OpenStack cloud, and a cost view with a group.
async fn seeded(pool: &PgPool) -> Result<PgService, Box<dyn std::error::Error>> {
    let statements = [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"CloudAccount\" (_id, version, \"projectId\", name, provider, \"accountId\") VALUES ('{ACCOUNT}', 1, '{PROJECT}', 'Prod', 'AWS', 'prod-account')"),
        format!("INSERT INTO \"CloudAccount\" (_id, version, \"projectId\", name, provider, \"accountId\") VALUES ('{OTHER_ACCOUNT}', 1, '{PROJECT}', 'Lab', 'AWS', 'lab-account')"),
        format!("INSERT INTO \"OpenStackCloud\" (_id, version, \"projectId\", name, slug) VALUES ('{OPENSTACK}', 1, '{PROJECT}', 'Lab', 'lab')"),
        format!("INSERT INTO \"CloudCostView\" (_id, version, \"projectId\", name) VALUES ('{VIEW}', 1, '{PROJECT}', 'Teams')"),
        format!("INSERT INTO \"CloudCostGroup\" (_id, version, \"projectId\", \"cloudCostViewId\", name, \"order\") VALUES ('{GROUP}', 1, '{PROJECT}', '{VIEW}', 'Payments', 1)"),
    ];
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &ModelHookDeps::default())?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        config,
    ))
}

/// Creates `data` in `table`, as the server does, and returns its id.
async fn create(
    service: &PgService,
    table: &'static PgTableDescriptor,
    data: PgRow,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let created = service
        .create(table, data, &InteractionProps::root(), vec![])
        .await?;
    let id = created.record.get("_id").and_then(Value::as_str);
    Ok(Uuid::parse_str(id.ok_or("no _id")?)?)
}

/// Why a create of `data` in `table` is refused; an error when it is not refused so.
async fn create_refusal(
    service: &PgService,
    table: &'static PgTableDescriptor,
    data: PgRow,
) -> Result<String, Box<dyn std::error::Error>> {
    let refused = service
        .create(table, data, &InteractionProps::root(), vec![])
        .await;
    match refused {
        Err(DbError::BadData(message)) => Ok(message),
        Err(other) => Err(format!("refused otherwise: {other}").into()),
        Ok(created) => Err(format!("created {:?}", created.record).into()),
    }
}

/// Updates the rows `query` names in `table` with `data`, returning how many it wrote.
async fn update(
    service: &PgService,
    table: &'static PgTableDescriptor,
    query: Value,
    data: Value,
) -> Result<u64, DbError> {
    let update_by = UpdateBy::new(row(query), row(data), InteractionProps::root());
    service.update_by(table, update_by).await
}

/// Why an update of the rows `query` names is refused; an error when it is not refused so.
async fn update_refusal(
    service: &PgService,
    table: &'static PgTableDescriptor,
    query: Value,
    data: Value,
) -> Result<String, Box<dyn std::error::Error>> {
    match update(service, table, query, data).await {
        Err(DbError::BadData(message)) => Ok(message),
        Err(other) => Err(format!("refused otherwise: {other}").into()),
        Ok(written) => Err(format!("wrote {written}").into()),
    }
}

fn by_id(id: Uuid) -> Value {
    json!({ "_id": id.to_string() })
}

/// The text of `column` of the row `id` of `table`, as PostgreSQL casts it.
async fn text_of(
    pool: &PgPool,
    table: &str,
    column: &str,
    id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let sql = format!("SELECT \"{column}\"::text FROM \"{table}\" WHERE _id = $1");
    let (text,): (Option<String>,) = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok(text)
}

/// `text_of` a JSON column, read back as JSON.
async fn json_of(
    pool: &PgPool,
    table: &str,
    column: &str,
    id: Uuid,
) -> Result<Value, Box<dyn std::error::Error>> {
    let text = text_of(pool, table, column, id).await?;
    Ok(serde_json::from_str(text.as_deref().unwrap_or("null"))?)
}

#[tokio::test]
async fn a_dismissal_names_a_recommendation_of_a_known_type() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let dismissals = table("RecommendationDismissal")?;

    let typo = of_project(json!({
        "recommendationType": "monitor", "recommendationId": "m-1", "resourceType": "Monitor"
    }));
    assert_eq!(
        create_refusal(&service, dismissals, typo).await?,
        "Invalid recommendation type: monitor. Valid types are Monitor, DataCheck, DataSource, SetupHealth, DataIssue."
    );
    let no_id = of_project(json!({"recommendationType": "Monitor", "resourceType": "Monitor"}));
    assert_eq!(
        create_refusal(&service, dismissals, no_id).await?,
        "Recommendation ID is required."
    );
    let no_type = of_project(json!({"recommendationId": "m-1", "resourceType": "Monitor"}));
    assert_eq!(
        create_refusal(&service, dismissals, no_type).await?,
        "Recommendation type is required."
    );

    let dismissal = of_project(json!({
        "recommendationType": "SetupHealth", "recommendationId": "m-1", "resourceType": "Monitor"
    }));
    let id = create(&service, dismissals, dismissal).await?;
    let kind = text_of(&pool, "RecommendationDismissal", "recommendationType", id).await?;
    assert_eq!(kind.as_deref(), Some("SetupHealth"));
    Ok(())
}

#[tokio::test]
async fn an_openstack_budget_keeps_an_amount_above_zero_and_whole_percent_thresholds() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let budgets = table("OpenStackBudget")?;
    let budget = |amount: Value| {
        of_project(json!({
            "openStackCloudId": OPENSTACK, "name": "Lab", "monthlyAmount": amount,
            "alertThresholds": "100, 50%, 50,0, \u{6f9}\u{6f0}"
        }))
    };

    let amount_error = "The monthly amount must be a number greater than 0.";
    for amount in [json!("0"), json!(""), json!(-5), json!("ten")] {
        assert_eq!(
            create_refusal(&service, budgets, budget(amount)).await?,
            amount_error
        );
    }
    let id = create(&service, budgets, budget(json!(" 250 "))).await?;
    let amount = text_of(&pool, "OpenStackBudget", "monthlyAmount", id).await?;
    assert_eq!(amount.as_deref(), Some("250"));
    let thresholds = text_of(&pool, "OpenStackBudget", "alertThresholds", id).await?;
    assert_eq!(thresholds.as_deref(), Some("50,90,100"));

    // An edit is checked for what it sends; thresholds that do not read are the defaults.
    let refused = update_refusal(&service, budgets, by_id(id), json!({"monthlyAmount": -1}));
    assert_eq!(refused.await?, amount_error);
    let edit = json!({"monthlyAmount": "99.5", "alertThresholds": "none"});
    assert_eq!(update(&service, budgets, by_id(id), edit).await?, 1);
    let amount = text_of(&pool, "OpenStackBudget", "monthlyAmount", id).await?;
    assert_eq!(amount.as_deref(), Some("99.5"));
    let thresholds = text_of(&pool, "OpenStackBudget", "alertThresholds", id).await?;
    assert_eq!(thresholds.as_deref(), Some("80,100"));
    assert_eq!(
        update(&service, budgets, by_id(id), json!({"name": "Labs"})).await?,
        1
    );
    let thresholds = text_of(&pool, "OpenStackBudget", "alertThresholds", id).await?;
    assert_eq!(thresholds.as_deref(), Some("80,100"));
    Ok(())
}

#[tokio::test]
async fn an_off_hours_schedule_reads_its_hours_one_way() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let schedules = table("CloudOffHoursSchedule")?;
    let schedule = |extra: Value| {
        let mut data =
            of_project(json!({"name": "Nights", "tagKey": " env ", "tagValue": " dev "}));
        data.extend(row(extra));
        data
    };

    // A new schedule runs Monday to Friday, 08:00 to 19:00, in UTC, unless it says otherwise.
    let id = create(&service, schedules, schedule(json!({"timezone": ""}))).await?;
    let column = |name: &'static str| text_of(&pool, "CloudOffHoursSchedule", name, id);
    assert_eq!(column("timezone").await?.as_deref(), Some("UTC"));
    assert_eq!(column("startTime").await?.as_deref(), Some("08:00"));
    assert_eq!(column("stopTime").await?.as_deref(), Some("19:00"));
    assert_eq!(column("tagKey").await?.as_deref(), Some("env"));
    assert_eq!(column("tagValue").await?.as_deref(), Some("dev"));
    assert_eq!(
        json_of(&pool, "CloudOffHoursSchedule", "workingDays", id).await?,
        json!(["Monday", "Tuesday", "Wednesday", "Thursday", "Friday"])
    );

    for (extra, problem) in [
        (
            json!({"timezone": "Mars/Olympus"}),
            "Choose the time zone the working hours are in, such as Europe/Berlin.",
        ),
        (
            json!({"startTime": "20:00", "stopTime": " 20:00"}),
            "Resources must stop at a different time than they start.",
        ),
        (
            json!({"tagKey": ""}),
            "Write the tag key that picks the resources, at most 128 characters.",
        ),
    ] {
        assert_eq!(
            create_refusal(&service, schedules, schedule(extra)).await?,
            problem
        );
    }

    // An edit is checked for what it writes, trimmed as it is kept.
    for (edit, problem) in [
        (
            json!({"stopTime": " 25:00 "}),
            "Write the stop time on a 24-hour clock, such as 19:00.",
        ),
        (
            json!({"workingDays": []}),
            "Pick the days resources run, from Monday to Sunday.",
        ),
    ] {
        assert_eq!(
            update_refusal(&service, schedules, by_id(id), edit).await?,
            problem
        );
    }
    let edit =
        json!({"timezone": " Europe/Berlin ", "startTime": " 07:30 ", "workingDays": ["Saturday"]});
    assert_eq!(update(&service, schedules, by_id(id), edit).await?, 1);
    assert_eq!(column("timezone").await?.as_deref(), Some("Europe/Berlin"));
    assert_eq!(column("startTime").await?.as_deref(), Some("07:30"));
    assert_eq!(
        json_of(&pool, "CloudOffHoursSchedule", "workingDays", id).await?,
        json!(["Saturday"])
    );
    Ok(())
}

/// A time written alone is checked with the other one that the schedule keeps: hours that begin
/// when they end would stop nothing (#20684).
#[tokio::test]
async fn an_off_hours_schedule_never_starts_and_stops_at_the_same_time() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let schedules = table("CloudOffHoursSchedule")?;
    let schedule = json!({"name": "Days", "tagKey": "env", "tagValue": "dev"});
    let days = create(&service, schedules, of_project(schedule)).await?;
    let schedule = json!({
        "name": "Mornings", "tagKey": "env", "tagValue": "test",
        "startTime": "05:00", "stopTime": "12:00",
    });
    create(&service, schedules, of_project(schedule)).await?;

    let both = json!({ "projectId": PROJECT });
    for (changed, edit) in [
        (by_id(days), json!({"startTime": "19:00"})),
        (by_id(days), json!({"stopTime": " 08:00 "})),
        (both, json!({"stopTime": "05:00"})),
    ] {
        assert_eq!(
            update_refusal(&service, schedules, changed, edit).await?,
            "Resources must stop at a different time than they start."
        );
    }

    let hours = || {
        sqlx::query_scalar::<_, String>(
            r#"SELECT "startTime" || ' to ' || "stopTime" FROM "CloudOffHoursSchedule"
               ORDER BY "name""#,
        )
        .fetch_all(&pool)
    };
    assert_eq!(hours().await?, ["08:00 to 19:00", "05:00 to 12:00"]);
    for (edit, saved) in [
        (json!({"stopTime": "08:30"}), "08:00 to 08:30"),
        (
            json!({"startTime": "08:30", "stopTime": "08:00"}),
            "08:30 to 08:00",
        ),
    ] {
        update(&service, schedules, by_id(days), edit).await?;
        assert_eq!(hours().await?, [saved, "05:00 to 12:00"]);
    }
    Ok(())
}

/// A schedule that is switched on, or picks others from then on, has no last run, so that its
/// next run is its first. Any other change leaves it one, and so does a save of what stands there.
#[tokio::test]
async fn an_off_hours_schedule_that_is_switched_on_or_picks_others_begins_anew() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let schedules = table("CloudOffHoursSchedule")?;
    let nights = json!({
        "name": "Nights", "tagKey": "env", "tagValue": "dev", "cloudAccountId": ACCOUNT,
        "stopsDatabases": false,
    });
    let nights = create(&service, schedules, of_project(nights)).await?;
    let weekends =
        json!({"name": "Weekends", "tagKey": "env", "tagValue": "test", "isEnabled": false});
    let weekends = create(&service, schedules, of_project(weekends)).await?;
    let has_last_run = async |id: Uuid| {
        let at = text_of(&pool, "CloudOffHoursSchedule", "lastRunAt", id).await;
        at.map(|at| at.is_some())
    };

    let as_it_stands = json!({
        "isEnabled": true, "tagKey": " env ", "tagValue": "dev", "cloudAccount": {"_id": ACCOUNT},
        "stopsInstances": true, "stopsDatabases": false,
    });
    let other_hours = json!({
        "name": "Evenings", "stopTime": "18:00", "timezone": "Europe/Berlin",
        "workingDays": ["Monday"],
    });
    for (edit, keeps_its_last_run) in [
        (as_it_stands, true),
        (other_hours, true),
        (json!({"stopsInstances": false}), true),
        (json!({"stopsInstances": true}), false),
        (json!({"stopsDatabases": true}), false),
        (json!({"isEnabled": false}), true),
        (json!({"isEnabled": true}), false),
        (json!({"tagKey": "stage"}), false),
        (json!({"tagValue": "Dev"}), false),
        (json!({"cloudAccountId": OTHER_ACCOUNT}), false),
        (json!({"cloudAccount": null}), false),
    ] {
        sqlx::query(r#"UPDATE "CloudOffHoursSchedule" SET "lastRunAt" = NOW()"#)
            .execute(&pool)
            .await?;
        update(&service, schedules, by_id(nights), edit.clone()).await?;
        assert_eq!(has_last_run(nights).await?, keeps_its_last_run, "{edit}");
        assert!(has_last_run(weekends).await?);
    }

    // Both are switched on at once: the one that is on already goes on as it was.
    sqlx::query(r#"UPDATE "CloudOffHoursSchedule" SET "lastRunAt" = NOW()"#)
        .execute(&pool)
        .await?;
    let both = json!({ "projectId": PROJECT });
    update(&service, schedules, both, json!({"isEnabled": true})).await?;
    assert!(has_last_run(nights).await?);
    assert!(!has_last_run(weekends).await?);
    Ok(())
}

#[tokio::test]
async fn a_view_made_per_tag_value_keeps_a_tag_key() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let views = table("CloudCostView")?;
    let key_error =
        "A view with one group per tag value needs the tag's key, such as team or cost-center.";

    let keyless = of_project(json!({"name": "Tags", "grouping": "TagValue", "tagKey": " "}));
    assert_eq!(create_refusal(&service, views, keyless).await?, key_error);
    let odd = of_project(json!({"name": "Odd", "grouping": "ByTag"}));
    assert_eq!(
        create_refusal(&service, views, odd).await?,
        "Choose how the view's groups are made: Rules, TagValue or OwnerTeam."
    );
    let long = of_project(json!({"name": "Long", "tagKey": "k".repeat(129)}));
    assert_eq!(
        create_refusal(&service, views, long).await?,
        "A tag's key is at most 128 characters."
    );

    let by_tag =
        of_project(json!({"name": "By team", "grouping": "TagValue", "tagKey": "  team "}));
    let by_tag = create(&service, views, by_tag).await?;
    assert_eq!(
        text_of(&pool, "CloudCostView", "tagKey", by_tag)
            .await?
            .as_deref(),
        Some("team")
    );
    let plain = create(
        &service,
        views,
        of_project(json!({"name": "Plain", "grouping": ""})),
    )
    .await?;
    assert_eq!(
        text_of(&pool, "CloudCostView", "grouping", plain)
            .await?
            .as_deref(),
        Some("Rules")
    );

    // An edit is read with what the view holds now.
    let to_tags = json!({"grouping": "TagValue"});
    assert_eq!(
        update_refusal(&service, views, by_id(plain), to_tags).await?,
        key_error
    );
    let key_away = json!({"tagKey": "  "});
    assert_eq!(
        update_refusal(&service, views, by_id(by_tag), key_away).await?,
        key_error
    );
    // Every view an edit names is read: one without a key refuses it for all.
    let all = json!({"projectId": PROJECT});
    assert_eq!(
        update_refusal(&service, views, all, json!({"grouping": "TagValue"})).await?,
        key_error
    );
    let both = json!({"grouping": "TagValue", "tagKey": " env "});
    assert_eq!(update(&service, views, by_id(plain), both).await?, 1);
    assert_eq!(
        text_of(&pool, "CloudCostView", "tagKey", plain)
            .await?
            .as_deref(),
        Some("env")
    );
    let to_rules = json!({"grouping": null, "tagKey": ""});
    assert_eq!(update(&service, views, by_id(by_tag), to_rules).await?, 1);
    assert_eq!(
        text_of(&pool, "CloudCostView", "grouping", by_tag)
            .await?
            .as_deref(),
        Some("Rules")
    );
    assert_eq!(
        text_of(&pool, "CloudCostView", "tagKey", by_tag).await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn cost_settings_keep_a_basis_percents_and_whole_days() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let settings = table("CloudCostSetting")?;

    for (data, error) in [
        (
            json!({"costBasis": "list"}),
            "The cost basis must be billed, amortized or net.",
        ),
        (
            json!({"commitmentUtilizationThreshold": 0}),
            "A threshold is a percent from 1 to 100.",
        ),
        (
            json!({"commitmentExpiryAlertDays": "soon"}),
            "Write the days before a commitment ends as whole days, separated by commas, such as 90, 30, 7.",
        ),
    ] {
        assert_eq!(
            create_refusal(&service, settings, of_project(data)).await?,
            error
        );
    }
    let setting =
        of_project(json!({"costBasis": "net", "commitmentExpiryAlertDays": "7,90 30;30"}));
    let id = create(&service, settings, setting).await?;
    let days = text_of(&pool, "CloudCostSetting", "commitmentExpiryAlertDays", id);
    assert_eq!(days.await?.as_deref(), Some("90, 30, 7"));

    let refused = update_refusal(
        &service,
        settings,
        by_id(id),
        json!({"commitmentCoverageThreshold": 150}),
    );
    assert_eq!(refused.await?, "A threshold is a percent from 1 to 100.");
    let edit = json!({"commitmentExpiryAlertDays": "14 , 60", "commitmentCoverageThreshold": "70"});
    assert_eq!(update(&service, settings, by_id(id), edit).await?, 1);
    let days = text_of(&pool, "CloudCostSetting", "commitmentExpiryAlertDays", id);
    assert_eq!(days.await?.as_deref(), Some("60, 14"));
    Ok(())
}

#[tokio::test]
async fn a_required_tag_is_one_rule_a_key_and_scope() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let tags = table("CloudRequiredTag")?;
    let duplicate = "This tag is already required here. Edit that one instead.";

    let team =
        of_project(json!({"tagKey": " Team ", "allowedValues": "Payments, payments,\nSearch"}));
    let team = create(&service, tags, team).await?;
    assert_eq!(
        text_of(&pool, "CloudRequiredTag", "tagKey", team)
            .await?
            .as_deref(),
        Some("Team")
    );
    assert_eq!(
        json_of(&pool, "CloudRequiredTag", "allowedValues", team).await?,
        json!(["Payments", "Search"])
    );
    // The project's key again, in any case, is refused; an account's own is another rule.
    let again = of_project(json!({"tagKey": "team"}));
    assert_eq!(create_refusal(&service, tags, again).await?, duplicate);
    let account_team = of_project(json!({"tagKey": "TEAM", "cloudAccount": {"_id": ACCOUNT}}));
    let account_team = create(&service, tags, account_team).await?;
    let account = text_of(&pool, "CloudRequiredTag", "cloudAccountId", account_team).await?;
    assert_eq!(account.as_deref(), Some(ACCOUNT));
    let account_again = of_project(json!({"tagKey": "team ", "cloudAccountId": ACCOUNT}));
    assert_eq!(
        create_refusal(&service, tags, account_again).await?,
        duplicate
    );
    // Keys that only start alike are other keys, however many there are.
    let te = create(&service, tags, of_project(json!({"tagKey": "te"}))).await?;
    create(&service, tags, of_project(json!({"tagKey": "teams"}))).await?;
    let many = format!(
        "INSERT INTO \"CloudRequiredTag\" (_id, version, \"projectId\", \"tagKey\") SELECT gen_random_uuid(), 1, '{PROJECT}', 'cost-' || n FROM generate_series(1, 150) n"
    );
    sqlx::query(sqlx::AssertSqlSafe(many.as_str()))
        .execute(&pool)
        .await?;
    create(&service, tags, of_project(json!({"tagKey": "cost"}))).await?;
    let cost_again = of_project(json!({"tagKey": "COST"}));
    assert_eq!(create_refusal(&service, tags, cost_again).await?, duplicate);
    // A create that names no project, by a caller in none, is checked against no project's.
    let ctx = HookContext {
        service: &service,
        table: tags,
    };
    let unscoped = CreateBy::new(row(json!({"tagKey": "team"})), InteractionProps::root());
    let on_create = CloudRequiredTagHooks
        .on_before_create(ctx, unscoped)
        .await?;
    assert_eq!(on_create.create_by.data.get("tagKey"), Some(&json!("team")));

    let two_accounts = of_project(json!({
        "tagKey": "env", "cloudAccountId": ACCOUNT, "cloudAccount": {"_id": OTHER_ACCOUNT}
    }));
    assert_eq!(
        create_refusal(&service, tags, two_accounts).await?,
        "Conflicting Cloud Account references were provided. cloudAccountId and cloudAccount are names for the same field and must hold the same value: send only one of them, or the same id in each."
    );
    let two_lines = of_project(json!({"tagKey": "a\nb"}));
    assert_eq!(
        create_refusal(&service, tags, two_lines).await?,
        "A required tag needs a key, such as team or cost-center, of at most 128 characters on one line."
    );

    // An edit's key and account are checked against the project's other rules.
    let own_key = json!({"tagKey": "Team"});
    assert_eq!(
        update(&service, tags, by_id(account_team), own_key).await?,
        1
    );
    let to_account = json!({"cloudAccountId": ACCOUNT});
    assert_eq!(
        update_refusal(&service, tags, by_id(team), to_account).await?,
        duplicate
    );
    let to_other = json!({"cloudAccount": {"_id": OTHER_ACCOUNT}});
    assert_eq!(update(&service, tags, by_id(team), to_other).await?, 1);
    let account = text_of(&pool, "CloudRequiredTag", "cloudAccountId", team).await?;
    assert_eq!(account.as_deref(), Some(OTHER_ACCOUNT));
    assert_eq!(
        update_refusal(&service, tags, by_id(te), json!({"tagKey": "TEAMS"})).await?,
        duplicate
    );
    let values = json!({"allowedValues": ["a", "A", " b "]});
    assert_eq!(update(&service, tags, by_id(te), values).await?, 1);
    assert_eq!(
        json_of(&pool, "CloudRequiredTag", "allowedValues", te).await?,
        json!(["a", "b"])
    );
    Ok(())
}

/// Numbers are kept as their text. More values than a tag may have, and what is no text, are
/// refused on a create and on an edit, which leaves the values it had.
#[tokio::test]
async fn a_required_tag_keeps_every_allowed_value_or_says_why_not() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let tags = table("CloudRequiredTag")?;
    let numbers = of_project(json!({"tagKey": "cost-center", "allowedValues": [4711, 4712]}));
    let id = create(&service, tags, numbers).await?;
    let kept = json!(["4711", "4712"]);
    assert_eq!(
        json_of(&pool, "CloudRequiredTag", "allowedValues", id).await?,
        kept
    );
    let cost_centers: Vec<u32> = (4000..4140).collect();
    for (values, error) in [
        (
            json!(cost_centers),
            "A required tag can have at most 100 allowed values. A pattern such as prod-* stands for several.",
        ),
        (
            json!(4711),
            "Allowed values must be a list of text, such as [\"payments\", \"4711\"].",
        ),
    ] {
        let another = of_project(json!({"tagKey": "team", "allowedValues": values}));
        assert_eq!(create_refusal(&service, tags, another).await?, error);
        let edit = json!({ "allowedValues": values });
        assert_eq!(
            update_refusal(&service, tags, by_id(id), edit).await?,
            error
        );
        assert_eq!(
            json_of(&pool, "CloudRequiredTag", "allowedValues", id).await?,
            kept
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_line_item_adds_an_amount_to_one_account_or_group() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let items = table("CloudCostLineItem")?;
    let item = |extra: Value| {
        let mut data = of_project(json!({
            "name": "Support", "amount": "12.5", "currency": " eur ", "startDate": "2026-03-01"
        }));
        data.extend(row(extra));
        data
    };
    let target = "Add the line item to an account or to a cost group, not both.";
    let end = "A line item's end date must be on or after its start date.";

    for (extra, error) in [
        (
            json!({"cloudAccountId": ACCOUNT, "cloudCostGroup": {"_id": GROUP}}),
            target,
        ),
        (json!({}), target),
        (
            json!({"cloudAccountId": ACCOUNT, "endDate": "2026-02-01"}),
            end,
        ),
        (
            json!({"cloudAccountId": ACCOUNT, "startDate": null}),
            "Choose the day a line item is for, or the first month it counts in.",
        ),
        (
            json!({"cloudAccountId": ACCOUNT, "kind": "Refund"}),
            "Choose whether the line item is a Charge or a Credit.",
        ),
        (
            json!({"cloudAccountId": ACCOUNT, "recurrence": "Weekly"}),
            "Choose whether the line item counts Once or Monthly.",
        ),
        (
            json!({"cloudAccountId": ACCOUNT, "amount": 0}),
            "The amount must be a number greater than 0. Choose Credit to take it off the spend.",
        ),
        (
            json!({"cloudAccountId": ACCOUNT, "currency": "euro"}),
            "The currency must be a three-letter code such as USD or EUR.",
        ),
    ] {
        assert_eq!(create_refusal(&service, items, item(extra)).await?, error);
    }

    let on_account = create(&service, items, item(json!({"cloudAccountId": ACCOUNT}))).await?;
    let column = |name: &'static str| text_of(&pool, "CloudCostLineItem", name, on_account);
    assert_eq!(column("amount").await?.as_deref(), Some("12.5"));
    assert_eq!(column("currency").await?.as_deref(), Some("EUR"));
    assert_eq!(column("kind").await?.as_deref(), Some("Charge"));
    assert_eq!(column("recurrence").await?.as_deref(), Some("Monthly"));
    let in_group = item(json!({"cloudCostGroup": {"_id": GROUP}, "kind": "Credit"}));
    let in_group = create(&service, items, in_group).await?;
    let group = text_of(&pool, "CloudCostLineItem", "cloudCostGroupId", in_group).await?;
    assert_eq!(group.as_deref(), Some(GROUP));

    // An edit is read with what the line item holds now, for what it leaves.
    for (edit, error) in [
        (json!({"endDate": "2026-01-15"}), end),
        (json!({"cloudCostGroupId": GROUP}), target),
        (json!({"cloudAccountId": null}), target),
        (
            json!({"startDate": ""}),
            "Choose the day a line item is for, or the first month it counts in.",
        ),
        (
            json!({"currency": "dollars"}),
            "The currency must be a three-letter code such as USD or EUR.",
        ),
    ] {
        assert_eq!(
            update_refusal(&service, items, by_id(on_account), edit).await?,
            error
        );
    }
    let moved = json!({"cloudAccount": {"_id": OTHER_ACCOUNT}, "endDate": "2026-04-01"});
    assert_eq!(update(&service, items, by_id(on_account), moved).await?, 1);
    assert_eq!(
        column("cloudAccountId").await?.as_deref(),
        Some(OTHER_ACCOUNT)
    );
    assert_eq!(
        column("endDate").await?.as_deref(),
        Some("2026-04-01 00:00:00+00")
    );
    let regrouped = json!({"cloudCostGroup": {"_id": GROUP}, "startDate": "2026-01-01"});
    assert_eq!(
        update(&service, items, by_id(in_group), regrouped).await?,
        1
    );
    let edit = json!({"amount": " 30 ", "currency": "usd", "kind": "", "recurrence": "Once"});
    assert_eq!(update(&service, items, by_id(on_account), edit).await?, 1);
    assert_eq!(column("amount").await?.as_deref(), Some("30"));
    assert_eq!(column("currency").await?.as_deref(), Some("USD"));
    assert_eq!(column("kind").await?.as_deref(), Some("Charge"));
    assert_eq!(column("recurrence").await?.as_deref(), Some("Once"));
    Ok(())
}

#[tokio::test]
async fn a_cloud_resource_a_person_archives_is_theirs_and_one_they_restore_is_left_be() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let resources = table("CloudResource")?;
    let swept = || async {
        sqlx::query_scalar::<_, Uuid>(
            r#"INSERT INTO "CloudResource"
               (version, "projectId", name, slug, "resourceIdentifier", "cloudResourceKind", "isArchived", "autoArchivedAt")
               VALUES (1, $1::uuid, 'volume', 'volume', gen_random_uuid()::text, 'resource', FALSE, now())
               RETURNING _id"#,
        )
        .bind(PROJECT)
        .fetch_one(&pool)
        .await
    };
    let (archived, restored, renamed) = (swept().await?, swept().await?, swept().await?);
    for (id, data) in [
        (archived, json!({ "isArchived": true })),
        (restored, json!({ "isArchived": false })),
        (renamed, json!({ "name": "disk" })),
    ] {
        assert_eq!(update(&service, resources, by_id(id), data).await?, 1);
    }
    let mark = |id| text_of(&pool, "CloudResource", "autoArchivedAt", id);
    assert_eq!(mark(archived).await?, None);
    assert!(mark(restored).await?.is_some());
    assert!(mark(renamed).await?.is_some());
    Ok(())
}
