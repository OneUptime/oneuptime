//! The service's SQL, and the refusals Postgres answers it with, against a real PostgreSQL
//! holding the Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`).

use ou_db_pg::{
    find_table, DbError, InteractionProps, PgService, PgServiceConfig, PostgresErrorTranslator,
    SqlxPgExecutor,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const NO_PROJECT: &str = "99999999-9999-4999-8999-999999999999";
const MONITOR_STATUS: &str = "66666666-6666-4666-8666-666666666666";

const INSERT_SERVICE: &str = "INSERT INTO \"Service\" (_id, version, \"projectId\", name, slug) \
     VALUES ($1::uuid, 1, $2::uuid, $3, $4)";

async fn insert_project(pool: &PgPool, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO \"Project\" (_id, version, name, slug) VALUES ($1::uuid, 1, 'Acme', $1)",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// The refusal of a write a real Postgres raised, as the service would answer it.
async fn refusal(
    pool: &PgPool,
    sql: &str,
    binds: &[&str],
    table: &str,
) -> Result<DbError, Box<dyn std::error::Error>> {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for bind in binds {
        query = query.bind(*bind);
    }
    match query.execute(pool).await {
        Ok(_) => Err(format!("Postgres wrote what it should refuse: {sql}").into()),
        Err(err) => Ok(PostgresErrorTranslator::translate_sqlx(&err, Some(table))),
    }
}

#[tokio::test]
async fn a_refused_write_is_told_by_the_key_postgres_names() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    insert_project(&pool, PROJECT).await?;
    sqlx::query(INSERT_SERVICE)
        .bind("22222222-2222-4222-8222-222222222222")
        .bind(PROJECT)
        .bind("checkout")
        .bind("checkout-1")
        .execute(&pool)
        .await?;

    // A second service of the same name in the project: the name is taken.
    let taken = refusal(
        &pool,
        INSERT_SERVICE,
        &[
            "33333333-3333-4333-8333-333333333333",
            PROJECT,
            "checkout",
            "checkout-2",
        ],
        "Service",
    )
    .await?;
    let DbError::NameTaken {
        key_columns,
        constraint,
        ..
    } = &taken
    else {
        return Err(format!("expected the name taken, got {taken:?}").into());
    };
    assert_eq!(key_columns, &["projectId", "name"]);
    assert_eq!(
        constraint.as_deref(),
        Some("IDX_80cd6d06b0ab8fbce9fea6d3bc")
    );
    assert_eq!(
        taken.to_string(),
        "A Service with the same Project Id, Name already exists. Please use different values and try again."
    );

    // A service of a project that is not there names the table it is missing from.
    let missing = refusal(
        &pool,
        INSERT_SERVICE,
        &[
            "44444444-4444-4444-8444-444444444444",
            NO_PROJECT,
            "cart",
            "cart",
        ],
        "Service",
    )
    .await?;
    assert_eq!(
        missing.to_string(),
        "This request references Project that does not exist. Please check the request and try again."
    );

    // A monitor status a template still changes monitors to: archive it instead, when the
    // status's own service deletes it; the general words when another delete reached it.
    sqlx::query(
        "INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, priority) \
         VALUES ($1::uuid, 1, $2::uuid, 'Degraded', 'degraded', '#ffaa00', 2)",
    )
    .bind(MONITOR_STATUS)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO \"ScheduledMaintenanceTemplate\" \
         (_id, version, \"projectId\", title, slug, \"templateName\", \"changeMonitorStatusToId\") \
         VALUES ($1::uuid, 1, $2::uuid, 'Upgrade', 'upgrade', 'Upgrade', $3::uuid)",
    )
    .bind("55555555-5555-4555-8555-555555555555")
    .bind(PROJECT)
    .bind(MONITOR_STATUS)
    .execute(&pool)
    .await?;
    let delete = "DELETE FROM \"MonitorStatus\" WHERE _id = $1::uuid";
    let own = refusal(&pool, delete, &[MONITOR_STATUS], "MonitorStatus").await?;
    assert_eq!(
        own.to_string(),
        "This monitor status can't be deleted while Scheduled Maintenance Template records still have it. Archive it instead: nobody can pick it again, and everything that has it keeps it."
    );
    let reached = refusal(&pool, delete, &[MONITOR_STATUS], "Project").await?;
    assert_eq!(
        reached.to_string(),
        "This item cannot be deleted because Scheduled Maintenance Template records still reference it. Please delete those records first, and then try again."
    );

    // A value Postgres cannot read as a uuid.
    let bad_id = refusal(&pool, delete, &["not-a-uuid"], "MonitorStatus").await?;
    assert_eq!(bad_id.http_status(), 400);
    assert!(bad_id
        .to_string()
        .starts_with("An ID in this request is not valid."));
    Ok(())
}

/// A filter on custom fields takes a number for one however it was typed in, finds a value by itself
/// and in a list, and keeps the records whose field nobody filled in when it asks for what is not
/// something.
#[tokio::test]
async fn records_are_found_by_their_custom_fields() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    insert_project(&pool, PROJECT).await?;
    let filled_in: [(&str, Option<Value>); 7] = [
        (
            "nine",
            Some(json!({"Score": "9", "Team": "Payments", "Due": "2026-08-17T00:00:00.000Z"})),
        ),
        (
            "ten",
            Some(
                json!({"Score": 10, "Team": ["Payments", "Billing"], "Due": "2026-08-18T10:30:00.000Z"}),
            ),
        ),
        ("null", Some(json!({"Score": " 25 ", "Team": null}))),
        ("text", Some(json!({"Score": "not-a-number", "Team": ""}))),
        (
            "list",
            Some(json!({"Team": [], "Owner": {"id": 7, "kind": "team"}})),
        ),
        ("keyless", Some(json!({}))),
        ("columnless", None),
    ];
    for (name, custom_fields) in &filled_in {
        sqlx::query(
            "INSERT INTO \"Service\" (_id, version, \"projectId\", name, slug, \"customFields\") \
             VALUES (gen_random_uuid(), 1, $1::uuid, $2, $2, $3)",
        )
        .bind(PROJECT)
        .bind(name)
        .bind(custom_fields)
        .execute(&pool)
        .await?;
    }
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let services = find_table("Service").ok_or("Service")?;
    let select: Map<String, Value> = serde_json::from_value(json!({ "name": true }))?;

    let every = [
        "nine",
        "ten",
        "null",
        "text",
        "list",
        "keyless",
        "columnless",
    ];
    let no_team = ["null", "text", "list", "keyless", "columnless"];
    let no_score = ["list", "keyless", "columnless"];
    let not_ten = ["nine", "null", "text", "list", "keyless", "columnless"];
    let operator = |kind: &str, value: Value| json!({"_type": kind, "value": value});
    let between = |start: Value, end: Value, includes_end: bool| json!({"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": includes_end});
    let score = |asked: Value| json!({ "Score": asked });
    let due = |asked: Value| json!({ "Due": asked });
    let team = |asked: Value| json!({ "Team": asked });
    let cases: Vec<(Value, &[&str])> = vec![
        // Numbers, whatever they are stored or asked as. A text that is none refuses no read.
        (score(operator("GreaterThan", json!("10"))), &["null"]),
        (
            score(operator("GreaterThanOrEqual", json!(10))),
            &["ten", "null"],
        ),
        (score(operator("LessThan", json!(10))), &["nine"]),
        (
            score(operator("LessThanOrEqual", json!("10"))),
            &["nine", "ten"],
        ),
        (
            score(between(json!(9), json!(25), true)),
            &["nine", "ten", "null"],
        ),
        (
            score(between(json!(9), json!("25"), false)),
            &["nine", "ten"],
        ),
        (
            score(operator("LessThanOrNull", json!(9))),
            &["nine", "list", "keyless", "columnless"],
        ),
        (
            score(operator("GreaterThanOrNull", json!(25))),
            &["null", "list", "keyless", "columnless"],
        ),
        (score(json!(10)), &["ten"]),
        (score(json!({"_type": "IsNull"})), &no_score),
        // Dates, by their text.
        (
            due(operator("GreaterThan", json!("2026-08-17T12:00:00.000Z"))),
            &["ten"],
        ),
        (
            due(between(
                json!("2026-08-17T00:00:00.000Z"),
                json!("2026-08-18T10:30:00.000Z"),
                false,
            )),
            &["nine"],
        ),
        // A value by itself and in a list.
        (team(json!("Payments")), &["nine", "ten"]),
        (team(operator("EqualTo", json!("Billing"))), &["ten"]),
        (team(json!(["Billing", "Support"])), &["ten"]),
        (
            team(operator("Includes", json!(["Billing", "Support"]))),
            &["ten"],
        ),
        (
            team(operator("IncludesAll", json!(["Payments", "Billing"]))),
            &["ten"],
        ),
        (
            team(operator("IncludesAll", json!(["Payments", "Payments"]))),
            &["nine", "ten"],
        ),
        (
            score(operator("Includes", json!([9, 10, true]))),
            &["nine", "ten"],
        ),
        (score(operator("IncludesAll", json!([10, "10"]))), &["ten"]),
        (team(operator("Search", json!("PAY"))), &["nine", "ten"]),
        (team(operator("StartsWith", json!("bill"))), &["ten"]),
        (
            team(operator("Wildcard", json!(["*ments", "x*"]))),
            &["nine", "ten"],
        ),
        (
            team(operator("Wildcard", json!(["PAY?ENTS", "b_lling"]))),
            &["nine", "ten"],
        ),
        (team(operator("Wildcard", json!(["pay", "B*G"]))), &["ten"]),
        // What nobody filled in is left out by no "not".
        (team(operator("NotEqual", json!("Billing"))), &not_ten),
        (team(operator("NotEqualOrNull", json!("Billing"))), &not_ten),
        (
            team(operator("IncludesNone", json!(["Payments"]))),
            &no_team,
        ),
        (
            team(operator("IncludesNone", json!(["Support", "Billing"]))),
            &not_ten,
        ),
        (team(operator("NotContains", json!("bill"))), &not_ten),
        (team(operator("NotWildcard", json!("bill*"))), &not_ten),
        (
            team(operator("NotWildcard", json!(["Bill*", "x*"]))),
            &not_ten,
        ),
        // Empty: missing, null, an empty text, or the list a cleared multi-select leaves.
        (team(json!(null)), &no_team),
        (team(json!({"_type": "IsNull"})), &no_team),
        (team(json!({"_type": "NotNull"})), &["nine", "ten"]),
        (
            team(operator("EqualToOrNull", json!("Billing"))),
            &["ten", "null", "text", "list", "keyless", "columnless"],
        ),
        // Nothing picked.
        (team(operator("Includes", json!([]))), &every),
        (team(operator("IncludesNone", json!([]))), &every),
        // Part of a value that is an object.
        (json!({"Owner": {"kind": "team"}}), &["list"]),
        // Every key has to hold.
        (
            json!({"Team": "Payments", "Score": operator("LessThan", json!(10))}),
            &["nine"],
        ),
        // The column as a whole.
        (json!({}), &["keyless", "columnless"]),
        (json!({"_type": "IsNull"}), &["keyless", "columnless"]),
        (json!(null), &["columnless"]),
        (json!(r#"{"Team": "Billing"}"#), &["ten"]),
    ];
    // Many keys are asked in another way than few: each of them once more, beside as many that no
    // service has.
    let beside_others = |custom_fields: &Value| -> Option<Value> {
        let mut keys = custom_fields.as_object()?.clone();
        if keys.is_empty() || keys.contains_key("_type") {
            return None;
        }
        let other = operator("NotEqual", json!("Something"));
        keys.extend((0..40).map(|at| (format!("Other {at}"), other.clone())));
        Some(Value::Object(keys))
    };
    let many = cases
        .iter()
        .filter_map(|(asked, found)| Some((beside_others(asked)?, *found)));
    let many: Vec<_> = many.collect();
    let mut wrong = Vec::new();
    for (custom_fields, expected) in cases.into_iter().chain(many) {
        let query: Map<String, Value> =
            serde_json::from_value(json!({"projectId": PROJECT, "customFields": custom_fields}))?;
        let root = InteractionProps::root();
        let found = service
            .find_by(services, query, Some(&select), None, 0, 20, &root, false)
            .await?;
        let names: BTreeSet<&str> = found
            .rows
            .iter()
            .filter_map(|row| row.get("name").and_then(Value::as_str))
            .collect();
        if names != expected.iter().copied().collect::<BTreeSet<_>>() {
            wrong.push(format!("{custom_fields} finds {names:?}, not {expected:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
